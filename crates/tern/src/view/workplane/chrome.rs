//! The card a sheet wears on the plane, as stencil-app's agent canvas draws
//! a run's sheet.
//!
//! On top: its kind, what it was asked and how long its turn has run; at
//! its foot: what it does now and how many tools it ran; over it the fog
//! its ring washes it with (`--wp-fog`, which the core's [`super::write`]
//! sets), a glint the ring sweeps across it as it turns to the front, and
//! scan lines as a turn starts. The head stands in for its pane's header:
//! the sheet moves by it, and its double-click frames the sheet. Nothing of
//! its program's chrome for a whole window shows while it lies on the
//! plane, omp's welcome and its dock (the composer) included; both come
//! back while a surface shows it ([`super::xp`], workplane.css). A tile
//! wears a preview's head: what it shows, and whether its agent just wrote
//! it ([`Badge`]).
//!
//! A click on a sheet goes into it, as on stencil-app's front sheet, unless
//! it lands on a control, on the head or ends a selection; on a tile it
//! goes into the tile.

use std::time::Duration;

use stencil_hash::{HashMap, HashSet};
use stencil_i18n::tr;
use stencil_term::{
	Document, Kind, Node,
	status::State,
	surface::part::{self, Chat},
};
use stencil_termview::GridMenu;
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, PointerButton, TimerId, Ui, ui};

use super::{Tern, ring, tab_of, xp};
use crate::{
	layout::Sheet,
	plugins::ops::agents,
	session::{Pane, Session, duration},
	view::menus,
};

/// How often the clocks of sheets whose agents work tick (ms).
const TICK_MS: f64 = 200.0;
/// What a click on a sheet or tile does not go in through: its controls,
/// its head and its resize grips.
const CONTROLS: &str = "button, a, input, textarea, select, [role='button'], [role='link'], \
                        [contenteditable], .wp-head, .wp-tile-head, .tn-pip-grip";

/// What a tile's agent did to the file it shows, until the user goes into
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(desktop), expect(dead_code, reason = "only desktop watches artifacts"))]
pub(super) enum Badge {
	/// Its agent wrote it while the plane watched.
	New,
	/// Its agent wrote it again while it hung.
	Updated,
}

/// What one Workplane put on its sheets' and tiles' panes.
#[derive(Debug, Default)]
pub(super) struct Chrome {
	/// One per pane on the plane.
	cards:  Vec<Card>,
	/// The tiles whose files their agents just wrote.
	badges: HashMap<u64, Badge>,
	/// Pane roots that hear clicks already: a pane back on the plane keeps
	/// its listeners.
	armed:  HashSet<NodeId>,
	/// Ticks the clocks while an agent works.
	timer:  Option<TimerId>,
}

/// What one pane on the plane wears.
#[derive(Debug)]
struct Card {
	/// The pane.
	pane:  u64,
	/// Its root.
	root:  NodeId,
	/// Its parts.
	look:  Look,
	/// What they say now.
	said:  Said,
	/// What its omp's document said, read at its screen's version
	/// ([`stencil_term::Screen::version`]): read again once it drew.
	facts: Option<(u64, Facts)>,
}

/// A card's parts.
#[derive(Clone, Copy, Debug)]
enum Look {
	/// A sheet's: `.wp-head` (`.kind`, `.title`, `.arts`, `.time`), `.wp-foot`
	/// (`.act`, `.n`) and the decorations over it.
	Sheet {
		/// `.wp-head`.
		head:   NodeId,
		/// `.kind`.
		kind:   NodeId,
		/// `.title`.
		title:  NodeId,
		/// `.arts`: the files its agent wrote, hanging off it.
		arts:   NodeId,
		/// The count in `.arts`.
		arts_n: NodeId,
		/// `.time`.
		time:   NodeId,
		/// `.wp-foot`.
		foot:   NodeId,
		/// `.act`.
		act:    NodeId,
		/// `.n`.
		n:      NodeId,
		/// `.wp-fog`, `.wp-glint`, `.wp-scan.t`, `.wp-scan.b`.
		decor:  [NodeId; 4],
	},
	/// A tile's `.wp-tile-head` (`.name`, `.badge`).
	Tile {
		/// `.wp-tile-head`.
		head:  NodeId,
		/// `.name`.
		name:  NodeId,
		/// `.badge`.
		badge: NodeId,
	},
}

impl Look {
	/// Its top-level nodes in the pane's root.
	fn nodes(self) -> Vec<NodeId> {
		match self {
			Self::Sheet { head, foot, decor, .. } => [head, foot].into_iter().chain(decor).collect(),
			Self::Tile { head, .. } => vec![head],
		}
	}
}

/// What a card says, as last written.
#[derive(Clone, Debug, Default, PartialEq)]
struct Said {
	/// A sheet: its kind; a tile: what it shows.
	kind:  String,
	/// A sheet: what its agent was asked.
	title: String,
	/// Its agent works.
	live:  bool,
	/// How long its turn has run.
	time:  String,
	/// What it does now.
	act:   String,
	/// How many tools it ran.
	n:     String,
	/// How many files its agent wrote hang off it.
	arts:  usize,
	/// A tile's badge.
	badge: Option<Badge>,
}

impl Chrome {
	/// Takes what it put on the panes away, as its Workplane goes.
	pub(super) fn release(&self, ui: &mut Ui<Tern>) {
		for card in &self.cards {
			take_off(ui, card);
		}
	}

	/// Badges tile `pane`: its agent just wrote the file it shows.
	#[cfg_attr(not(desktop), expect(dead_code, reason = "only desktop watches artifacts"))]
	pub(super) fn badge(&mut self, pane: u64, badge: Badge) {
		self.badges.insert(pane, badge);
	}

	/// Clears tile `pane`'s badge: the user went into it.
	pub(super) fn seen(&mut self, pane: u64) {
		self.badges.remove(&pane);
	}

	/// What sheet `pane`'s card calls it (what its agent was asked), once
	/// it wears one: the ring's back chip names it so.
	pub(super) fn title(&self, pane: u64) -> Option<&str> {
		self
			.cards
			.iter()
			.find(|card| card.pane == pane)
			.map(|card| card.said.title.as_str())
			.filter(|title| !title.is_empty())
	}
}

/// Takes `card`'s parts off its pane's root.
fn take_off(ui: &mut Ui<Tern>, card: &Card) {
	for node in card.look.nodes() {
		if ui.contains(node) {
			ui.remove(node);
		}
	}
	if ui.contains(card.root) {
		for class in ["wp-sheet", "wp-tile", "live"] {
			ui.remove_class(card.root, class);
		}
	}
}

/// Follows the session for Workplane `id`, which shows: each sheet and tile
/// wears its card, saying what its block does now.
pub(super) fn sync(app: &mut Tern, id: u64) {
	let Some(tab) = tab_of(app, id) else {
		return;
	};
	// Each pane on the plane, with the sheet it hangs off when a tile.
	let lying: Vec<(u64, Option<Sheet>)> = tab
		.sheets
		.iter()
		.flat_map(|s| {
			std::iter::once((s.pane, None)).chain(s.tiles.iter().map(|t| (t.pane, Some(s.clone()))))
		})
		.collect();
	let sheets = tab.sheets.clone();
	let Tern { ui, stage, session, .. } = app;
	let roots: Vec<(u64, Option<NodeId>)> = lying
		.iter()
		.map(|(pane, _)| (*pane, stage.pane_root(*pane)))
		.collect();
	let Some(view) = stage.workplane_mut(id) else {
		return;
	};
	let chrome = &mut view.chrome;
	// A pane that left the plane, or whose view came anew, takes its card off.
	chrome.cards.retain(|card| {
		let keep = roots
			.iter()
			.any(|&(pane, root)| pane == card.pane && root == Some(card.root));
		if !keep {
			take_off(ui, card);
		}
		keep
	});
	let now = stencil_time::clock::now();
	let mut live = false;
	for ((pane, hangs_off), (_, root)) in lying.iter().zip(&roots) {
		let Some(root) = *root else {
			continue;
		};
		let Some(block) = session.pane(*pane) else {
			continue;
		};
		if !chrome.cards.iter().any(|c| c.pane == *pane) {
			let look = if hangs_off.is_some() {
				mount_tile(ui, root, block)
			} else {
				mount_sheet(ui, root, *pane)
			};
			if chrome.armed.insert(root) {
				arm(ui, root, *pane);
			}
			chrome
				.cards
				.push(Card { pane: *pane, root, look, said: Said::default(), facts: None });
		}
		let badge = chrome.badges.get(pane).copied();
		let Some(card) = chrome.cards.iter_mut().find(|c| c.pane == *pane) else {
			continue;
		};
		let said = if hangs_off.is_some() {
			Said { kind: block.label(), badge, ..Said::default() }
		} else {
			let sheet = sheets.iter().find(|s| s.pane == *pane);
			let facts = read(card, block);
			sheet_said(session, sheet, block, facts, now, &card.said)
		};
		live |= said.live;
		write(ui, card, said);
	}
	// While an agent works its clock ticks.
	if live && chrome.timer.is_none() {
		chrome.timer = Some(ui.after(TICK_MS, move |app: &mut Tern| {
			if let Some(view) = app.stage.workplane_mut(id) {
				view.chrome.timer = None;
			}
			if super::shown(app) == Some(id) {
				sync(app, id);
			}
		}));
	}
}

/// Mounts a sheet's parts on pane root `root`.
fn mount_sheet(ui: &mut Ui<Tern>, root: NodeId, pane: u64) -> Look {
	ui.add_class(root, "wp-sheet");
	let head = ui!(ui, root =>
		<div class="wp-head">
			<i class="dot"/>
			<span ref=kind class="kind"/>
			<span ref=title class="title"/>
			<span class="grow"/>
			<span ref=arts class="arts"><i:doc/><span ref=arts_n/></span>
			<span ref=time class="time"/>
		</div>
	);
	let foot = ui!(ui, root =>
		<div class="wp-foot" aria-hidden="true">
			<i class="spin"/>
			<span ref=act class="act"/>
			<span ref=n class="n"/>
		</div>
	);
	let fog = ui!(ui, root => <div class="wp-fog" aria-hidden="true"/>).root;
	let glint = ui!(ui, root => <div class="wp-glint" aria-hidden="true"/>).root;
	let scan_t = ui!(ui, root => <div class="wp-scan t" aria-hidden="true"/>).root;
	let scan_b = ui!(ui, root => <div class="wp-scan b" aria-hidden="true"/>).root;
	let handle = head.root;
	ui.on(handle, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		head_press(app, pane, ev);
	});
	ui.on(handle, EventKind::DblClick, move |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		if let Some(plane) = app.session.workplane_of(pane) {
			super::frame(app, plane, pane);
		}
	});
	Look::Sheet {
		head:   handle,
		kind:   head.kind,
		title:  head.title,
		arts:   head.arts,
		arts_n: head.arts_n,
		time:   head.time,
		foot:   foot.root,
		act:    foot.act,
		n:      foot.n,
		decor:  [fog, glint, scan_t, scan_b],
	}
}

/// Mounts a tile's head on pane root `root`, the icon of what `block` is.
fn mount_tile(ui: &mut Ui<Tern>, root: NodeId, block: &Pane) -> Look {
	ui.add_class(root, "wp-tile");
	let (head, name, badge) = if block.page().is_some() {
		let r = ui!(ui, root =>
			<div class="wp-tile-head">
				<i:globe/><span ref=name class="name"/><span ref=badge class="badge"/>
			</div>
		);
		(r.root, r.name, r.badge)
	} else if block.file().is_some() {
		let r = ui!(ui, root =>
			<div class="wp-tile-head">
				<i:doc/><span ref=name class="name"/><span ref=badge class="badge"/>
			</div>
		);
		(r.root, r.name, r.badge)
	} else {
		let r = ui!(ui, root =>
			<div class="wp-tile-head">
				<i:terminal/><span ref=name class="name"/><span ref=badge class="badge"/>
			</div>
		);
		(r.root, r.name, r.badge)
	};
	Look::Tile { head, name, badge }
}

/// Listens on pane root `root` (pane `pane`) for a click that goes in.
fn arm(ui: &mut Ui<Tern>, root: NodeId, pane: u64) {
	ui.on(root, EventKind::Click, move |app: &mut Tern, ev: &mut Event| click(app, pane, ev));
}

/// A press on sheet `pane`'s head: it takes the focus and moves by the
/// primary button; the secondary opens its block's menu.
fn head_press(app: &mut Tern, pane: u64, ev: &mut Event) {
	let secondary =
		ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.secondary);
	if super::super::panedrag::middle_close(app, pane, ev) {
		return;
	}
	super::grab(app, pane, ev);
	if secondary {
		ev.stop();
		menus::pane_menu(app, pane, GridMenu { x: ev.x, y: ev.y, ..GridMenu::default() });
	}
}

/// A click on pane `pane` on the plane: a sheet or tile goes in, unless it
/// landed on a control or the head, ended a selection or a surface shows it
/// already; a sheet its ring turned away turns back to the front.
fn click(app: &mut Tern, pane: u64, ev: &mut Event) {
	let Some(id) = app
		.session
		.workplane_of(pane)
		.filter(|&plane| plane != pane)
	else {
		return;
	};
	if ev.button != PointerButton::Primary
		|| app.ui.closest(ev.target, CONTROLS).is_some()
		|| !stencil_ui::input::selection_text(app.ui.document()).is_empty()
		|| app
			.stage
			.workplane(id)
			.is_some_and(|view| view.xp.is_open())
	{
		return;
	}
	let tile = app.session.tile(pane).is_some();
	if !tile && ring::press_sheet(app, id, pane) {
		ev.stop();
		return;
	}
	ev.stop();
	let target = if tile {
		if let Some(view) = app.stage.workplane_mut(id) {
			view.chrome.seen(pane);
		}
		xp::Target::Tile(pane)
	} else {
		xp::Target::Sheet(pane)
	};
	xp::open(app, id, target);
}

/// What `card`'s sheet `block` says in its chat's document, live or ended
/// ([`agents::chat`]): read again only once its screen drew.
fn read(card: &mut Card, block: &Pane) -> Facts {
	let Some(term) = block.term.as_ref().or(block.ended.as_ref()) else {
		return Facts::default();
	};
	let version = term.screen().version();
	match &card.facts {
		Some((seen, facts)) if *seen == version => facts.clone(),
		_ => {
			let facts = agents::chat(block).map_or_default(|surface| Facts::of(surface.doc()));
			card.facts = Some((version, facts.clone()));
			facts
		},
	}
}

/// What sheet `block`'s card says at `now`, given what its omp's document
/// says (`facts`) and what the card said last (`before`): a clock that
/// stopped keeps what it showed.
fn sheet_said(
	session: &Session,
	sheet: Option<&Sheet>,
	block: &Pane,
	facts: Facts,
	now: jiff::Timestamp,
	before: &Said,
) -> Said {
	let live = block.working() || facts.working.is_some() || facts.running > 0;
	let time = match block.signals.since.filter(|_| live) {
		Some(since) => duration(Duration::try_from(now.duration_since(since)).unwrap_or_default()),
		None => before.time.clone(),
	};
	let act = if live && facts.running > 0 {
		tr!("stage.workplane.waiting_on", count = facts.running)
	} else if live {
		facts
			.working
			.filter(|label| !label.is_empty())
			.unwrap_or_else(|| tr!("stage.workplane.working").into_owned())
	} else {
		match block.state() {
			Some(State::Blocked) => tr!("stage.workplane.needs_you").into_owned(),
			Some(State::Error) => tr!("stage.workplane.failed").into_owned(),
			Some(State::Done) => tr!("stage.workplane.done").into_owned(),
			// Its prompt waits for its program to take input.
			_ if block.agent.prompt.is_some() => tr!("stage.workplane.starting").into_owned(),
			_ if facts.prompt.is_some() || !before.time.is_empty() => {
				tr!("stage.workplane.done").into_owned()
			},
			_ => tr!("stage.workplane.ready").into_owned(),
		}
	};
	let kind = if block.is_agent() {
		tr!("stage.workplane.kind_agent")
	} else {
		tr!("stage.workplane.kind_shell")
	};
	let arts = sheet.map_or(0, |s| {
		s.tiles
			.iter()
			.filter(|t| session.pane(t.pane).is_some_and(|p| p.file().is_some()))
			.count()
	});
	Said {
		kind: kind.into_owned(),
		title: facts
			.prompt
			.or_else(|| block.agent.prompt.clone())
			.unwrap_or_else(|| block.label()),
		live,
		time,
		act,
		n: match facts.tools {
			0 => String::new(),
			count => tr!("stage.workplane.tools", count = count),
		},
		arts,
		badge: None,
	}
}

/// What a sheet's card reads of its omp's document.
#[derive(Clone, Debug, Default, PartialEq)]
struct Facts {
	/// The first prompt it was given.
	prompt:  Option<String>,
	/// The label of its working row while a turn runs (`omp.working`).
	working: Option<String>,
	/// How many of its subagents run.
	running: usize,
	/// How many tools it ran.
	tools:   usize,
}

impl Facts {
	/// Reads `doc`: its transcript (`main`), its subagents ([`ring::running`])
	/// and its dock.
	fn of(doc: &Document) -> Self {
		let mut facts = Self { running: ring::running(doc), ..Self::default() };
		if let Some(main) = doc.get("main") {
			facts.walk(doc, main);
		}
		if let Some(dock) = doc.get("dock") {
			let working = find(doc, dock, &|n| role(n) == "omp.working");
			facts.working = working.map(|row| {
				find(doc, row, &|n| role(n) == "omp.working.label")
					.map_or_default(|label| text(doc, label))
			});
		}
		facts
	}

	/// Takes in what `node` and its subtree say.
	fn walk(&mut self, doc: &Document, node: &Node) {
		if part::chat(node) == Some(Chat::Prompt) && self.prompt.is_none() {
			// What was asked, not the card's time or its tools' row.
			let said = doc
				.children(node)
				.find(|n| n.kind() == Kind::Md)
				.or_else(|| {
					doc.children(node)
						.find(|n| n.kind() == Kind::Text && role(n).is_empty())
				})
				.map(|n| text(doc, n))
				.filter(|t| !t.is_empty());
			self.prompt = said;
		}
		if node.kind() == Kind::Tool || (node.kind() == Kind::Card && part::omp_tool(node).is_some())
		{
			self.tools += 1;
		}
		for child in doc.children(node) {
			self.walk(doc, child);
		}
	}
}

/// `node`'s omp role, else empty.
fn role(node: &Node) -> &str {
	node
		.prop("role")
		.and_then(|r| r.as_str())
		.unwrap_or_default()
}

/// The first node at or under `node` that `hit` takes.
fn find<'a>(doc: &'a Document, node: &'a Node, hit: &dyn Fn(&Node) -> bool) -> Option<&'a Node> {
	if hit(node) {
		return Some(node);
	}
	doc.children(node).find_map(|child| find(doc, child, hit))
}

/// The text `node` and its subtree show, on one line.
fn text(doc: &Document, node: &Node) -> String {
	fn collect(doc: &Document, node: &Node, out: &mut String) {
		let own = node.text();
		if !own.is_empty() {
			out.push_str(own);
			out.push(' ');
		} else if let Some(spans) = node.prop("spans").and_then(|s| s.as_array()) {
			for span in spans {
				if let Some(t) = span.get("t").and_then(|t| t.as_str()) {
					out.push_str(t);
				}
			}
			out.push(' ');
		}
		for child in doc.children(node) {
			collect(doc, child, out);
		}
	}
	let mut out = String::new();
	collect(doc, node, &mut out);
	out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Writes what `said` changed of `card`.
fn write(ui: &mut Ui<Tern>, card: &mut Card, said: Said) {
	if card.said == said {
		return;
	}
	let before = std::mem::replace(&mut card.said, said);
	let said = &card.said;
	let changed = |a: &str, b: &str| a != b;
	match card.look {
		Look::Sheet { kind, title, arts, arts_n, time, act, n, .. } => {
			if changed(&before.kind, &said.kind) {
				ui.set_text(kind, &said.kind);
			}
			if changed(&before.title, &said.title) {
				ui.set_text(title, &tr!("stage.workplane.sheet_title", title = said.title.as_str()));
				ui.set_attr(title, "title", said.title.clone());
			}
			if changed(&before.time, &said.time) {
				ui.set_text(time, &said.time);
			}
			if changed(&before.act, &said.act) {
				ui.set_text(act, &said.act);
			}
			if changed(&before.n, &said.n) {
				ui.set_text(n, &said.n);
			}
			if before.arts != said.arts {
				ui.toggle_class(arts, "on", said.arts > 0);
				ui.set_text(arts_n, &said.arts.to_string());
			}
			if before.live != said.live {
				ui.toggle_class(card.root, "live", said.live);
			}
		},
		Look::Tile { name, badge, .. } => {
			if changed(&before.kind, &said.kind) {
				ui.set_text(name, &said.kind);
			}
			if before.badge != said.badge {
				let word = match said.badge {
					Some(Badge::New) => tr!("stage.workplane.badge_new"),
					Some(Badge::Updated) => tr!("stage.workplane.badge_updated"),
					None => "".into(),
				};
				ui.set_text(badge, &word);
				ui.toggle_class(badge, "on", said.badge.is_some());
			}
		},
	}
}

#[cfg(test)]
mod tests {
	use serde_json::{Value, json};
	use stencil_term::{Config, Screen};

	use super::*;

	/// A screen whose omp surface holds `ops` (TSP `add`s under its regions
	/// `main` and `dock`).
	fn screen(ops: Value) -> Screen {
		let mut screen = Screen::with_config(80, 24, Config { surfaces: true, ..Config::default() });
		let mut send = |verb: &str, body: Value| {
			screen.feed(format!("\x1b_tsp;{verb};{body}\x1b\\").as_bytes());
		};
		send("o", json!({"id": "s1", "mode": "inline", "role": "omp.session"}));
		send(
			"f",
			json!({"sf": "s1", "s": 1, "ops": [
				["add", "main", "s1", null, {"id": "main", "k": "col"}],
				["add", "dock", "s1", null, {"id": "dock", "k": "col"}],
			]}),
		);
		send("f", json!({"sf": "s1", "s": 2, "ops": ops}));
		screen
	}

	/// What a card reads of the surface `ops` build.
	fn facts(ops: Value) -> Facts {
		Facts::of(screen(ops).surfaces().live().expect("surface").doc())
	}

	#[test]
	fn a_card_reads_the_first_prompt_the_working_row_and_what_its_agent_ran() {
		let facts = facts(json!([
			["add", "p", "main", null, { "id": "p", "k": "card", "p": { "role": "omp.user" },
				"c": [
					{ "id": "p.t", "k": "text", "p": { "role": "omp.user.time", "text": "17:50" } },
					{ "id": "p.0", "k": "md", "p": { "text": "Audit the  auth module" } },
				] }],
			["add", "q", "main", null, { "id": "q", "k": "card", "p": { "role": "omp.user" },
				"c": [{ "id": "q.0", "k": "md", "p": { "text": "Now add rate limiting" } }] }],
			["add", "t1", "main", null, { "id": "t1", "k": "card", "p": { "role": "omp.tool.read" } }],
			["add", "t2", "main", null, { "id": "t2", "k": "card", "p": { "role": "omp.tool.task" },
				"c": [
					{ "id": "a1", "k": "agent", "p": { "name": "Map", "status": "running" } },
					{ "id": "a2", "k": "agent", "p": { "name": "Audit", "status": "done" } },
					{ "id": "a3", "k": "agent", "p": { "name": "Rate", "status": "running" } },
				] }],
			["add", "w", "dock", null, { "id": "w", "k": "row", "p": { "role": "omp.working" },
				"c": [
					{ "id": "w.age", "k": "elapsed", "p": { "age": 3400 } },
					{ "id": "w.label", "k": "shimmer",
						"p": { "role": "omp.working.label", "text": "Watching 3 agents" } },
				] }],
		]));
		assert_eq!(facts, Facts {
			prompt:  Some(String::from("Audit the auth module")),
			working: Some(String::from("Watching 3 agents")),
			running: 2,
			tools:   2,
		});
	}

	#[test]
	fn a_card_without_a_turn_running_has_no_working_row() {
		let facts = facts(json!([
			["add", "r", "main", null, { "id": "r", "k": "card", "p": { "role": "omp.assistant" },
				"c": [{ "id": "r.0", "k": "md", "p": { "text": "Done." } }] }],
		]));
		assert_eq!(facts, Facts::default());
	}
}
