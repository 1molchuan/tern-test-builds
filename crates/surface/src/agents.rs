//! omp's subagents on the phone ([`Env::phone`]): the way into an agent, the
//! way home, and who you are talking to. Nothing here draws on the desktop.
//!
//! - The Task card's agent rows ([`crate::kinds::work`]) enter their agent on a
//!   tap (`focus:<id>` on the composer, the action the viewing header's crumbs
//!   send) and wear a chevron (`.ag-enter`, `span.ag-chev`); a long press
//!   offers Open, the row's details and the agent hub ([`row_menu`]).
//! - The HUD's agents segment (the `omp.hud.seg` whose click opens the hub,
//!   `agents.open`) is a chip: violet `N running ›` while agents run, gray
//!   `Agents ›` once every one is done (`.ag-chip[.ag-live]`); holding it lists
//!   the session's agents to jump to, then the hub and, while a turn runs, Stop
//!   ([`quick_jump`]). omp on a host with the `tray` feature sends its tray
//!   (`omp.tray`) instead, which the phone draws as the same chip
//!   ([`crate::tray`]): the hub, the hold and the Main chip work from either.
//! - Two or more levels down, a Main chip (`button.sf-deco.ag-main`) leads the
//!   HUD row while the composer is folded: one tap to the main session.
//! - The folded composer's caption names the agent it writes to ([`caption`],
//!   `.sf-caption.ag-viewing`).
//! - [`viewing`] tells the host which agent omp shows, for its title.
//! - The menus answer with local actions (`agent:<verb>[:<id>]`, [`local`]):
//!   they act on other nodes than the one the menu is for, or confirm first.

use serde_json::{Value, json};
use stencil_hash::{HashMap, HashSet};
use stencil_math::Vec2;
use stencil_term::{
	Document, Kind, Node,
	surface::part::{self, Chat},
};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, HasUi, NodeId, PointerButton, Tag, Ui};

use crate::{
	Haptic,
	kinds::chips,
	props::Props,
	text,
	view::{self, Cx, MenuItem, MenuRow, Output, State},
};

/// The hub's click action on the HUD's agents segment.
const HUB_ACT: &str = "agents.open";
/// The prefix of the composer's actions that show an agent (`focus:<id>`).
const FOCUS_ACT: &str = "focus:";
/// The prefix of the local actions the menus answer with ([`local`]).
const LOCAL: &str = "agent:";

/// What the phone keeps for omp's subagents between syncs (a field of
/// [`State`]).
#[derive(Default)]
pub(crate) struct Agents {
	/// The composer's node (its `focus:<id>` actions show an agent).
	composer: Option<String>,
	/// The way back to the main session: the node and its click action.
	main:     Option<(String, String)>,
	/// The HUD's agents segment node, whose click opens the hub.
	hub:      Option<String>,
	/// A turn runs (the composer's `pending` tone): Stop is offered.
	running:  bool,
	/// The Main chip, while drawn.
	chip:     Option<NodeId>,
	/// The agents segment's element listened on for a hold.
	seg:      Option<NodeId>,
	/// The agents the transcript's Task cards name, in order, and the
	/// `main` subtree stamp they were read at.
	roster:   (Option<u64>, Vec<Agent>),
	/// The agents omp's tray has a card for (`omp.tray`), in its order.
	carded:   Vec<Agent>,
	/// Where the last agent menu opened (viewport px): its confirm opens
	/// there too.
	at:       Vec2,
	/// Hub pickers switched to their tree, by node id.
	treed:    HashSet<String>,
	/// The open hub's rows: each agent's status dot.
	dots:     HashMap<String, String>,
	/// The picker element listened on for a row's hold.
	held:     HashSet<NodeId>,
	/// A hub action asked for before the hub opened (`kill`, the agent): it
	/// runs on that agent as the hub's Agents tab draws.
	pending:  Option<(String, String)>,
}

impl Agents {
	/// The HUD's agents segment node, whose click opens the hub.
	pub(crate) fn hub(&self) -> Option<String> {
		self.hub.clone()
	}

	/// The composer's node, whose actions show an agent or stop the turn.
	pub(crate) fn composer(&self) -> Option<String> {
		self.composer.clone()
	}

	/// Runs hub action `act` on `agent` once the hub's Agents tab draws.
	pub(crate) fn defer(&mut self, act: &str, agent: &str) {
		self.pending = Some((act.to_owned(), agent.to_owned()));
	}
}

/// An agent a Task card names.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Agent {
	/// Its id (what `focus:` takes).
	id:     String,
	/// Its status (`running`, `done`, `failed`, …).
	status: String,
	/// What it was asked, on one line.
	task:   String,
}

/// The subagent omp shows ([`viewing`]): what its composer and transcript
/// say about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Viewing {
	/// Its name.
	pub agent:      String,
	/// How many levels are above it (the main session is one).
	pub depth:      usize,
	/// The level right above it (`Main` for a top-level agent).
	pub parent:     String,
	/// Its turn runs.
	pub running:    bool,
	/// The model its composer names, when it names one.
	pub model:      Option<String>,
	/// What it has cost (its composer's usage), when known.
	pub cost:       Option<String>,
	/// How full its context is (0–1) and that as words (`19K / 200K`).
	pub context:    Option<(f32, String)>,
	/// What it was asked: its transcript's first user turn.
	pub assignment: Option<String>,
}

/// The subagent omp shows (its viewing header, `omp.composer.agent`), with
/// its depth, whether its turn runs and its model; `None` on the main
/// session.
pub fn viewing(doc: &Document) -> Option<Viewing> {
	let dock = doc.get("dock")?;
	let agent = first(doc, dock, |n| role(n) == Some("omp.composer.agent"))?;
	let name = plain(agent);
	if name.is_empty() {
		return None;
	}
	let composer = first(doc, dock, |n| role(n).is_some_and(|r| r.starts_with("omp.editor")));
	let running = composer.is_some_and(|c| Props(c.props()).tone() == Some("pending"));
	let part = |r: &str| {
		composer
			.and_then(|c| first(doc, c, |n| role(n) == Some(r)))
			.map(|m| leaf_text(doc, m))
			.filter(|m| !m.is_empty())
	};
	let context = composer
		.and_then(|c| first(doc, c, |n| role(n) == Some("omp.composer.context")))
		.and_then(|m| {
			let p = Props(m.props());
			#[expect(clippy::cast_possible_truncation, reason = "a fraction")]
			let v = p.num("value")?.clamp(0.0, 1.0) as f32;
			let label = p.str("label").unwrap_or_default();
			let label = match p.str("total") {
				Some(total) if !label.is_empty() => format!("{label} of {total}"),
				_ => label.to_owned(),
			};
			Some((v, label))
		});
	let assignment = doc
		.get("main")
		.and_then(|m| first(doc, m, |n| part::chat(n) == Some(Chat::Prompt)))
		.map(|u| leaf_text(doc, u))
		.filter(|a| !a.is_empty());
	let above = view::ancestors(doc);
	Some(Viewing {
		agent: name,
		depth: above.len(),
		parent: above.last().map_or_default(|l| l.label.clone()),
		running,
		model: part("omp.composer.model"),
		cost: part("omp.composer.usage"),
		context,
		assignment,
	})
}

/// The name the folded composer's caption shows on the phone while omp
/// shows a subagent: the agent's; `None` elsewhere (the host's caption).
pub(crate) fn caption<A: HasUi>(cx: &Cx<'_, A>) -> Option<String> {
	if !cx.env.phone {
		return None;
	}
	let dock = cx.doc().get("dock")?;
	first(cx.doc(), dock, |n| role(n) == Some("omp.composer.agent"))
		.map(plain)
		.filter(|n| !n.is_empty())
}

/// Keeps the phone's agent controls (see the module docs): the HUD chip and
/// its hold, the Main chip, and what the menus act on. True when the DOM
/// changed.
pub(crate) fn sync<A: HasUi>(cx: &mut Cx<'_, A>) -> bool {
	let doc = cx.doc();
	let phone = cx.env.phone;
	let composer = view::composer_node(cx.st, doc);
	let above = view::ancestors(doc);
	let ag = &mut cx.st.chrome.agents;
	ag.composer = composer.map(|n| n.id().to_owned());
	ag.running = composer.is_some_and(|c| Props(c.props()).tone() == Some("pending"));
	ag.main = above.first().map(|l| (l.node.clone(), l.act.clone()));
	let dock = doc.get("dock");
	let seg = dock
		.and_then(|d| first(doc, d, |n| role(n) == Some("omp.hud.seg") && click(n) == Some(HUB_ACT)));
	// omp's tray takes `agents.open` as its pill's segment did.
	let tray = dock.and_then(|d| doc.children(d).find(|n| crate::tray::is_tray(n)));
	ag.hub = seg.or(tray).map(|n| n.id().to_owned());
	if phone && let Some(main) = doc.get("main") {
		let stamp = main.subtree();
		if ag.roster.0 != Some(stamp) {
			ag.roster = (Some(stamp), roster(doc, main));
		}
	}
	let carded = match tray {
		Some(t) if phone => tray_agents(doc, t),
		_ => Vec::new(),
	};
	cx.st.chrome.agents.carded = carded;
	let mut changed = sync_seg(cx, seg, tray, phone);
	let hud = dock
		.and_then(|d| first(doc, d, |n| role(n) == Some("omp.hud")))
		.or(tray)
		.filter(|n| !Props(n.props()).flag("hidden"))
		.and_then(|n| cx.st.nodes.get(n.id()))
		.map(|m| m.el);
	let host = (phone && above.len() >= 2)
		.then(|| hud.map(Host::Lead).or_else(|| floor(cx).map(Host::Before)))
		.flatten();
	changed |= sync_main(cx, host);
	changed
}

/// Where the Main chip goes.
#[derive(Clone, Copy)]
enum Host {
	/// First in this row (the HUD row).
	Lead(NodeId),
	/// In the dock, right before this child of it.
	Before(NodeId),
}

/// Marks the HUD's agents segment as the phone's chip (`.ag-chip`, and
/// `.ag-live` while it counts running agents) and listens for a hold on it.
fn sync_seg<A: HasUi>(
	cx: &mut Cx<'_, A>,
	seg: Option<&Node>,
	tray: Option<&Node>,
	phone: bool,
) -> bool {
	let el = seg.and_then(|n| cx.st.nodes.get(n.id())).map(|m| m.el);
	// The tray's chip draws itself; only its hold is wired here.
	let held = el.or_else(|| tray.and_then(|t| crate::tray::chip_el(cx.st, cx.ui, t.id())));
	let live = seg.is_some_and(|n| n.children().iter().any(|c| c.ends_with("count")));
	if let Some(el) = el {
		cx.ui.toggle_class(el, "ag-chip", phone);
		cx.ui.toggle_class(el, "ag-live", phone && live);
		if phone {
			let label = if live {
				"Agents running, open the agent hub"
			} else {
				"Open the agent hub"
			};
			cx.ui.set_attr(el, "aria-label", label.to_owned());
			cx.ui.set_attr(el, "role", "button");
		}
	}
	if cx.st.chrome.agents.seg == held || !phone {
		return false;
	}
	cx.st.chrome.agents.seg = held;
	if let Some(el) = held {
		cx.on(el, EventKind::PointerDown, |st: &mut State, ui, ev| quick_jump(st, ui, ev));
	}
	false
}

/// The dock's child holding the composer: where the Main chip goes when
/// the HUD row doesn't show.
fn floor<A: HasUi>(cx: &Cx<'_, A>) -> Option<NodeId> {
	let dock = cx.st.regions[1];
	let col = view::composer_node(cx.st, cx.doc())?;
	let el = cx.st.nodes.get(col.id())?.el;
	cx.ui
		.inclusive_ancestors(el)
		.find(|&a| cx.ui.parent(a) == Some(dock))
}

/// Keeps the Main chip at `host` (leading the HUD row; else before the
/// composer, in the dock); none without a host. True when the DOM changed.
fn sync_main<A: HasUi>(cx: &mut Cx<'_, A>, host: Option<Host>) -> bool {
	let old = cx
		.st
		.chrome
		.agents
		.chip
		.take()
		.filter(|&c| cx.ui.contains(c));
	let Some(host) = host else {
		if let Some(old) = old {
			cx.ui.remove(old);
			return true;
		}
		return false;
	};
	let chip = old.unwrap_or_else(|| {
		let ui = &mut *cx.ui;
		let b = ui.create(Tag::Button);
		ui.add_class(b, "sf-deco");
		ui.add_class(b, "ag-main");
		ui.add_class(b, "tp-press");
		ui.add_class(b, "tp-btn");
		ui.set_attr(b, "title", "Back to the main session");
		ui.set_attr(b, "aria-label", "Back to the main session");
		chips::append_icon(ui, b, Icon::Home);
		let t = ui.create(Tag::Span);
		ui.append_text(t, "Main");
		ui.append(b, t);
		cx.on(b, EventKind::Click, |st: &mut State, ui, ev| {
			ev.stop();
			if let Some((node, act)) = st.chrome.agents.main.clone() {
				view::run_action(st, ui, &node, &act, ev);
				st.out.push(Output::Haptic(Haptic::Light));
			}
		});
		b
	});
	cx.st.chrome.agents.chip = Some(chip);
	let (parent, before) = match host {
		Host::Lead(row) => (row, cx.ui.children(row).first().copied()),
		Host::Before(child) => (cx.st.regions[1], Some(child)),
	};
	let kids = cx.ui.children(parent);
	let at = kids.iter().position(|&c| c == chip);
	let placed = match host {
		Host::Lead(_) => at == Some(0),
		Host::Before(child) => at.is_some_and(|i| kids.get(i + 1) == Some(&child)),
	};
	if placed {
		return false;
	}
	cx.ui
		.insert_before(parent, chip, before.filter(|&b| b != chip));
	true
}

/// The agents the transcript's Task cards name, in order of first mention,
/// each with its latest status.
fn roster(doc: &Document, main: &Node) -> Vec<Agent> {
	let mut out: Vec<Agent> = Vec::new();
	let mut stack = vec![main];
	while let Some(node) = stack.pop() {
		if node.kind() == Kind::Agent {
			let p = Props(node.props());
			if let Some(name) = p.str("name").filter(|n| !n.is_empty()) {
				let agent = Agent {
					id:     agent_id(name),
					status: p.str("status").unwrap_or("pending").to_owned(),
					task:   text::plain(&p.text("task")),
				};
				match out.iter_mut().find(|a| a.id == agent.id) {
					Some(a) => *a = agent,
					None => out.push(agent),
				}
			}
		}
		let at = stack.len();
		stack.extend(doc.children(node));
		stack[at..].reverse();
	}
	out
}

/// The agents omp's tray `tray` has a card for: each card's `ref` (the id
/// focusing takes), status and what it does.
fn tray_agents(doc: &Document, tray: &Node) -> Vec<Agent> {
	doc.children(tray)
		.filter(|c| {
			let p = Props(c.props());
			p.str("role") == Some("omp.tray.card") && p.str("item") == Some("agent")
		})
		.filter_map(|c| {
			let p = Props(c.props());
			let task = first(doc, c, |n| role(n) == Some("omp.tray.doing")).map_or_default(plain);
			Some(Agent {
				id: p.str("ref")?.to_owned(),
				status: p.str("status").unwrap_or("running").to_owned(),
				task,
			})
		})
		.collect()
}

/// The id omp focuses an agent by, from the name its Task card shows
/// (nesting drawn as `A>B` is `A.B`).
pub(crate) fn agent_id(name: &str) -> String {
	name.replace('>', ".")
}

/// Holding the HUD's agents chip: the session's agents to jump to (a medium
/// impact as the menu lifts), then the hub and, while a turn runs, Stop.
fn quick_jump<A: 'static>(st: &mut State, ui: &mut Ui<A>, ev: &mut Event) {
	if ev.button != PointerButton::Secondary {
		return;
	}
	ev.prevent();
	ev.stop();
	let r = ui.rect(ev.current);
	let ag = &st.chrome.agents;
	let (Some(hub), Some(_)) = (ag.hub.clone(), ag.composer.as_ref()) else {
		return;
	};
	let mut items: Vec<MenuItem> = Vec::with_capacity(ag.roster.1.len() + 5);
	items.push(MenuItem { row: MenuRow::Header, label: "Jump to".into(), ..MenuItem::default() });
	if ag.main.is_some() {
		items.push(MenuItem {
			icon: Some("home".into()),
			..MenuItem::new(format!("{LOCAL}main"), "Main")
		});
	}
	let carded = ag
		.carded
		.iter()
		.filter(|c| ag.roster.1.iter().all(|a| a.id != c.id));
	for a in ag.roster.1.iter().chain(carded) {
		items.push(MenuItem {
			icon: Some(status_icon(&a.status).into()),
			detail: (!a.task.is_empty()).then(|| a.task.clone()),
			..MenuItem::new(format!("{LOCAL}open:{}", a.id), a.id.clone())
		});
	}
	items.push(MenuItem { row: MenuRow::Separator, ..MenuItem::default() });
	items.push(MenuItem { icon: Some("users".into()), ..MenuItem::new(HUB_ACT, "All agents…") });
	if ag.running
		&& ag
			.roster
			.1
			.iter()
			.chain(&ag.carded)
			.any(|a| a.status == "running")
	{
		items.push(MenuItem {
			icon: Some("stop".into()),
			danger: true,
			detail: Some("Stops this turn and the agents it started".into()),
			..MenuItem::new(format!("{LOCAL}stop"), "Stop running agents")
		});
	}
	st.chrome.agents.at = r.origin();
	st.out.push(Output::Haptic(Haptic::Medium));
	st.out
		.push(Output::Menu { node: hub, item: None, x: r.x, y: r.y, items });
}

/// The icon a menu row shows for an agent's `status`.
fn status_icon(status: &str) -> &'static str {
	match status {
		"running" | "pending" => "activity",
		"done" | "idle" => "check",
		"failed" => "x",
		"aborted" => "slash",
		_ => "pause",
	}
}

/// Whether a click on Task card row `row` entered its agent (the phone's
/// `.ag-enter` rows): `focus:<id>` goes to the composer, as a crumb's does.
pub(crate) fn enter<A: 'static>(st: &mut State, ui: &mut Ui<A>, row: NodeId, ev: &Event) -> bool {
	if !ui.has_class(row, "ag-enter") {
		return false;
	}
	let (Some(id), Some(composer)) = (
		ui.attr(row, "data-agent")
			.and_then(|v| v.text())
			.map(|t| t.to_string()),
		st.chrome.agents.composer.clone(),
	) else {
		return false;
	};
	view::run_action(st, ui, &composer, &format!("{FOCUS_ACT}{id}"), ev);
	true
}

/// A long press on Task card row `row` of agent node `node`: Open, the
/// row's details (when it folds) and the agent hub; a medium impact as it
/// lifts.
pub(crate) fn row_menu<A: 'static>(
	st: &mut State,
	ui: &mut Ui<A>,
	node: &str,
	row: NodeId,
	ev: &mut Event,
) {
	if ev.button != PointerButton::Secondary || !ui.has_class(row, "ag-enter") {
		return;
	}
	let Some(id) = ui
		.attr(row, "data-agent")
		.and_then(|v| v.text())
		.map(|t| t.to_string())
	else {
		return;
	};
	ev.prevent();
	ev.stop();
	let r = ui.rect(row);
	let mut items = vec![MenuItem {
		icon: Some("open".into()),
		..MenuItem::new(format!("{LOCAL}open:{id}"), format!("Open {id}"))
	}];
	if ui.has_class(ui.parent(row).unwrap_or(row), "collapsible") {
		let open = !ui.has_class(ui.parent(row).unwrap_or(row), "collapsed");
		items.push(MenuItem {
			icon: Some(if open { "minimize" } else { "expand" }.into()),
			..MenuItem::new(
				format!("{LOCAL}details"),
				if open { "Hide details" } else { "Show details" },
			)
		});
	}
	if st.chrome.agents.hub.is_some() {
		items.push(MenuItem {
			icon: Some("users".into()),
			..MenuItem::new(format!("{LOCAL}hub"), "All agents…")
		});
	}
	st.chrome.agents.at = Vec2::new(r.x + 16.0, r.y + r.h);
	st.out.push(Output::Haptic(Haptic::Medium));
	st.out.push(Output::Menu {
		node: node.to_owned(),
		item: None,
		x: r.x + 16.0,
		y: r.y + r.h,
		items,
	});
}

/// Runs local action `act` chosen from a menu on node `id` (`agent:…`, see
/// the module docs); false for any other action, which resolves as usual.
pub(crate) fn local<A: HasUi>(cx: &mut Cx<'_, A>, id: &str, act: &str) -> bool {
	let Some(rest) = act.strip_prefix(LOCAL) else {
		return false;
	};
	let (verb, arg) = rest.split_once(':').unwrap_or((rest, ""));
	let ag = &cx.st.chrome.agents;
	match verb {
		"open" => {
			if let Some(c) = ag.composer.clone() {
				cx.st
					.event(json!({ "ev": "action", "id": c, "act": format!("{FOCUS_ACT}{arg}") }));
			}
		},
		"main" => {
			if let Some((node, act)) = ag.main.clone() {
				cx.st
					.event(json!({ "ev": "action", "id": node, "act": act }));
			}
		},
		"details" => {
			cx.st.toggle(cx.ui, id);
		},
		"hub" => {
			if let Some(h) = ag.hub.clone() {
				cx.st
					.event(json!({ "ev": "action", "id": h, "act": HUB_ACT }));
			}
		},
		"stop" => {
			if let Some(c) = ag.composer.clone() {
				cx.st
					.event(json!({ "ev": "action", "id": c, "act": "interrupt" }));
				cx.st.out.push(Output::Haptic(Haptic::Rigid));
			}
		},
		_ => return hub_local(cx, id, verb, arg),
	}
	true
}

/// Marks omp's agent pickers on the phone and wires their rows' holds
/// (called last in [`crate::kinds::picker::render`]): the hub's Agents tab
/// (`.ag-hub`), always drawn as the tree (it asks omp for its By parent
/// projection once), its Activity tab (`.ag-acts`) and the agent types
/// (`.ag-defs`, omp's agents config). A hold on a hub row selects it and
/// offers Open, Revive and Kill… (which confirms); on an agent type, Customize
/// override…, its switch, Model… and Reload.
pub(crate) fn picker<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, root: NodeId) {
	let p = Props(node.props());
	let hub = p
		.arr("tabs")
		.iter()
		.any(|t| t.get("id").and_then(Value::as_str) == Some("activity"));
	let defs = !hub && p.str("noun") == Some("agents");
	let acts = hub && p.str("tab") == Some("activity");
	let phone = cx.env.phone;
	cx.ui.toggle_class(root, "ag-hub", phone && hub && !acts);
	cx.ui.toggle_class(root, "ag-acts", phone && acts);
	cx.ui.toggle_class(root, "ag-defs", phone && defs);
	if !phone || !(hub || defs) {
		return;
	}
	let id = node.id().to_owned();
	if hub && !acts {
		let flat = p.arr("actions").iter().any(|a| {
			a.get("id").and_then(Value::as_str) == Some("view")
				&& a.get("on").and_then(Value::as_bool) == Some(false)
		});
		if flat && cx.st.chrome.agents.treed.insert(id.clone()) {
			cx.st
				.event(json!({ "ev": "action", "id": id, "act": "view" }));
		}
		if let Some((act, agent)) = cx.st.chrome.agents.pending.take() {
			cx.st
				.event(json!({ "ev": "select", "id": id, "item": agent }));
			cx.st.event(json!({ "ev": "action", "id": id, "act": act }));
			cx.st.out.push(Output::Haptic(Haptic::Success));
		}
		cx.st.chrome.agents.dots = p
			.arr("items")
			.iter()
			.filter_map(|v| {
				let i = Props(v.as_object()?);
				Some((i.str("id")?.to_owned(), i.str("dot").unwrap_or_default().to_owned()))
			})
			.collect();
	}
	if cx.st.chrome.agents.held.insert(root) {
		cx.on(root, EventKind::PointerDown, move |st: &mut State, ui, ev| hub_menu(st, ui, &id, ev));
	}
}

/// A hold on a row of agent picker `picker` (see [`picker`]).
fn hub_menu<A: 'static>(st: &mut State, ui: &mut Ui<A>, picker: &str, ev: &mut Event) {
	if ev.button != PointerButton::Secondary {
		return;
	}
	let root = ev.current;
	let Some(row) = ui
		.inclusive_ancestors(ev.target)
		.take_while(|&a| a != root)
		.find(|&a| {
			ui.attr(a, "data-pk")
				.and_then(|v| v.text())
				.is_some_and(|v| &*v == "row")
		})
	else {
		return;
	};
	let Some(item) = ui
		.attr(row, "data-v")
		.and_then(|v| v.text())
		.map(|v| v.to_string())
	else {
		return;
	};
	let items = if ui.has_class(root, "ag-hub") {
		let dot = st.chrome.agents.dots.get(&item).map_or("", String::as_str);
		let revivable = matches!(dot, "muted" | "error");
		vec![
			MenuItem { row: MenuRow::Header, label: item.clone(), ..MenuItem::default() },
			MenuItem {
				icon: Some("open".into()),
				..MenuItem::new(format!("{LOCAL}enter:{item}"), "Open chat")
			},
			MenuItem {
				icon: Some("refresh".into()),
				disabled: (!revivable)
					.then(|| "Only parked or killed agents can be revived".to_owned()),
				..MenuItem::new(format!("{LOCAL}do:revive:{item}"), "Revive")
			},
			MenuItem { row: MenuRow::Separator, ..MenuItem::default() },
			MenuItem {
				icon: Some("x-circle".into()),
				danger: true,
				disabled: (dot == "error").then(|| "Already killed".to_owned()),
				..MenuItem::new(format!("{LOCAL}kill:{item}"), "Kill…")
			},
		]
	} else if ui.has_class(root, "ag-defs") {
		let on = !ui.has_class(row, "off");
		vec![
			MenuItem {
				icon: Some("pen".into()),
				..MenuItem::new(format!("{LOCAL}do:configure:{item}"), "Customize override…")
			},
			MenuItem {
				checked: Some(on),
				..MenuItem::new(format!("{LOCAL}do:toggle:{item}"), "Enabled")
			},
			MenuItem {
				icon: Some("cpu".into()),
				..MenuItem::new(format!("{LOCAL}do:model:{item}"), "Model…")
			},
			MenuItem { row: MenuRow::Separator, ..MenuItem::default() },
			MenuItem {
				icon: Some("refresh".into()),
				..MenuItem::new(format!("{LOCAL}do:reload:{item}"), "Reload")
			},
		]
	} else {
		return;
	};
	ev.prevent();
	ev.stop();
	let r = ui.rect(row);
	st.event(json!({ "ev": "select", "id": picker, "item": item }));
	st.chrome.agents.at = Vec2::new(r.x + 16.0, r.y + r.h);
	st.out.push(Output::Haptic(Haptic::Medium));
	st.out.push(Output::Menu {
		node: picker.to_owned(),
		item: None,
		x: r.x + 16.0,
		y: r.y + r.h,
		items,
	});
}

/// Runs a hub menu's local action `verb` (`arg` the agent, or `act:agent`)
/// on picker `picker`; false for a verb it doesn't know.
fn hub_local<A: HasUi>(cx: &mut Cx<'_, A>, picker: &str, verb: &str, arg: &str) -> bool {
	match verb {
		"enter" => {
			cx.st
				.event(json!({ "ev": "activate", "id": picker, "item": arg }));
		},
		"kill" => {
			// Kill can't be taken back: it says what stops and what stays first.
			let (x, y) = (cx.st.chrome.agents.at.x, cx.st.chrome.agents.at.y);
			let items = vec![
				MenuItem { row: MenuRow::Header, label: format!("Kill {arg}?"), ..MenuItem::default() },
				MenuItem {
					disabled: Some(String::new()),
					..MenuItem::new("", "Its turn stops now. Its transcript stays with this session.")
				},
				MenuItem { row: MenuRow::Separator, ..MenuItem::default() },
				MenuItem {
					icon: Some("x-circle".into()),
					danger: true,
					..MenuItem::new(format!("{LOCAL}do:kill:{arg}"), format!("Kill {arg}"))
				},
				MenuItem::new(format!("{LOCAL}cancel"), "Cancel"),
			];
			cx.st.out.push(Output::Haptic(Haptic::Warning));
			cx.st
				.out
				.push(Output::Menu { node: picker.to_owned(), item: None, x, y, items });
		},
		"do" => {
			let Some((act, item)) = arg.split_once(':') else {
				return true;
			};
			cx.st
				.event(json!({ "ev": "select", "id": picker, "item": item }));
			cx.st
				.event(json!({ "ev": "action", "id": picker, "act": act }));
			if matches!(act, "kill" | "revive") {
				cx.st.out.push(Output::Haptic(Haptic::Success));
			}
		},
		"cancel" => {},
		_ => return false,
	}
	true
}

/// The `role` prop of `node`.
fn role(node: &Node) -> Option<&str> {
	Props(node.props()).str("role")
}

/// The `actions.click` of `node`.
fn click(node: &Node) -> Option<&str> {
	Props(node.props())
		.obj("actions")
		.and_then(|a| a.str("click"))
}

/// `node`'s own text (`text` or `spans`), plain.
fn plain(node: &Node) -> String {
	text::plain(&Props(node.props()).spans_or_text())
}

/// The text of `node`'s first descendant (itself included) that has any.
fn leaf_text(doc: &Document, node: &Node) -> String {
	first(doc, node, |n| !plain(n).is_empty()).map_or_default(plain)
}

/// The first node under `root` (itself included) satisfying `want`, depth
/// first.
fn first<'d>(doc: &'d Document, root: &'d Node, want: impl Fn(&Node) -> bool) -> Option<&'d Node> {
	let mut stack = vec![root];
	while let Some(node) = stack.pop() {
		if want(node) {
			return Some(node);
		}
		let at = stack.len();
		stack.extend(doc.children(node));
		stack[at..].reverse();
	}
	None
}
