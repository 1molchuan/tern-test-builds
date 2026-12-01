//! The tab card: what a tab tells when the pointer rests on it, in the tab
//! bar and the vertical list. A glass card beside the tab (`.tbc`,
//! `styles/tab-card.css`), over everything and never hit:
//!
//! - its name and shortcut, when it has a name ([`super::tabbar::tab_name`]);
//! - each of its blocks with its app icon ([`deck`]) and label, the first with
//!   the shortcut when the tab has no name;
//! - what their processes use together, on one row: CPU (in percent of one
//!   core, as process monitors print it) and memory, each with its icon and a
//!   gauge of what the tab may use (its resource limits, else the machine)
//!   whose gradient runs from calm to hot as it fills, the icon warning and
//!   alarming past [`LEVELS`] (`data-level`).
//!
//! **Timing**, a tooltip's: the pointer resting [`DELAY_MS`] on a tab shows
//! its card; while one shows, or for [`WARM_MS`] after one hid, another tab's
//! shows at once. Leaving the tab hides it; a press, key or scroll hides it
//! until the pointer leaves the tab. The tab's tooltip stays silent while its
//! card shows: its `title` says the same in words for assistive technology
//! ([`super::tabbar::tooltip`]).
//!
//! **Load.** While a card shows, a load session with the daemon of each host
//! the tab's terminals run on ([`LoadSession`]) sums every pane's program and
//! the processes below it there: at once, again after [`FIRST`] (the first
//! sample with CPU shares), then every [`EVERY`]. Figures read `–` until
//! measured; daemons too old to measure (below
//! [`crate::daemon::wire::LOAD_LEVEL`]) leave the row out.

use std::time::Duration;

use stencil_kit::{Kbds, shortcut_keys};
use stencil_math::Vec2;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, EventKind, NodeId, TimerId, Ui,
	css::Property,
	gfx::Rect,
	input::HoverWatch,
	placement::{Side, place},
	ui,
};

use super::{
	Tern,
	deck::{self, Card, Deck},
	procs::units,
	tabdrag::List,
};
use crate::{
	daemon::client::{Client, LoadSession},
	limits::Limits,
	session::hosts::{self, HostId},
};

/// How long (ms) the pointer rests on a tab before its card shows.
const DELAY_MS: f64 = 350.0;
/// How long (ms) after a card hid the next one shows without a rest.
const WARM_MS: f64 = 200.0;
/// The interval to the second sample, the first with CPU shares.
const FIRST: Duration = Duration::from_millis(300);
/// The interval after that.
const EVERY: Duration = Duration::from_secs(2);
/// The share of what the tab may use past which a figure warns, and past
/// which it alarms.
const LEVELS: (f32, f32) = (0.6, 0.85);
/// CPU (percent of one core) from which the CPU figure is full and alarms,
/// whatever the tab may use.
const HOT_CPU: f32 = 200.0;
/// Room between the tab and its card (CSS px).
const GAP: f32 = 6.0;
/// The card's least room from the window's edges (CSS px).
const EDGE: f32 = 8.0;

/// The tab under the pointer, its card and what measures it.
#[derive(Default)]
pub struct TabCard {
	/// The tab row under the pointer.
	hover:      Option<Hover>,
	/// Shows its card once the pointer rested ([`DELAY_MS`]).
	timer:      Option<TimerId>,
	/// The card showing.
	shown:      Option<Shown>,
	/// Until when (document ms) the next card shows at once ([`WARM_MS`]).
	warm_until: f64,
	/// The row a press, key or scroll silenced until the pointer leaves it.
	silenced:   Option<NodeId>,
	/// The sessions measuring the tab's panes, one per host.
	measures:   Vec<Measure>,
	/// The session's version they last followed: they follow the tab again
	/// only once it may have changed.
	measured:   Option<u64>,
	/// What they measured together.
	load:       Option<Load>,
}

/// A tab row under the pointer.
#[derive(Clone)]
struct Hover {
	/// The tab.
	tab:        u64,
	/// Its row: a strip's tab button or a vertical list's row.
	node:       NodeId,
	/// Its shortcut as its list shows it (`⌘1`; empty without one).
	keys:       String,
	/// The list it is in: the card goes under a strip's tab, beside a
	/// vertical list's row.
	list:       List,
	/// [`stencil_ui::input::InputState::dismissals`] as the pointer came:
	/// a press, key or scroll before the card shows keeps it from showing.
	dismissals: u64,
}

/// The card showing.
struct Shown {
	/// `.tbc`.
	root:  NodeId,
	/// The row it tells about, its tooltip silenced.
	host:  NodeId,
	/// What it shows, as last drawn.
	drawn: Option<Content>,
	/// Where it sits (CSS px at its zoom), as last placed.
	at:    Vec2,
}

/// What a card shows.
#[derive(Clone, Debug, PartialEq)]
struct Content {
	/// The tab's name.
	name:      Option<String>,
	/// Its shortcut.
	keys:      String,
	/// Its blocks and their labels.
	panes:     Vec<(Card, String)>,
	/// Its resource limits: what its gauges fill toward.
	limits:    Limits,
	/// A load session measures it: the load row shows.
	measuring: bool,
	/// What it measured.
	load:      Option<Load>,
}

/// What a tab's processes use together, and the machines they run on.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Load {
	/// Percent of one core; `None` until a sample measured CPU.
	cpu:    Option<f32>,
	/// Resident memory in bytes.
	memory: u64,
	/// The machines' logical CPUs.
	cores:  usize,
	/// The machines' physical memory in bytes.
	total:  u64,
}

/// One host's session measuring the tab's panes there.
struct Measure {
	/// The host.
	host:    HostId,
	/// The session with its daemon.
	session: LoadSession,
	/// Its interval: [`FIRST`] until a sample measured CPU, then [`EVERY`].
	every:   Duration,
}

/// Has tab `tab`'s row `root` in `list` show the tab's card while the
/// pointer rests on it; `keys` is its shortcut as the row shows it.
pub fn watch(ui: &mut Ui<Tern>, root: NodeId, tab: u64, keys: String, list: List) {
	ui.on(root, EventKind::PointerEnter, move |app: &mut Tern, _: &mut Event| {
		let dismissals = app.ui.input().dismissals();
		enter(app, Hover { tab, node: root, keys: keys.clone(), list, dismissals });
	});
	ui.on(root, EventKind::PointerLeave, move |app: &mut Tern, _: &mut Event| {
		leave(app, root);
	});
}

/// Brings the card showing up to date with its tab after a render, and
/// hides it on a press, key or scroll, or while a menu is open.
pub fn sync(app: &mut Tern) {
	let (Some(shown), Some(hover)) = (&app.tabcard.shown, &app.tabcard.hover) else {
		return;
	};
	if app.ui.input().dismissals() != hover.dismissals || super::menus::is_open(app) {
		app.tabcard.silenced = Some(hover.node);
		close(app);
		return;
	}
	if !live(app, shown.host) {
		// Its list rebuilt the row: the new row under the pointer takes the
		// card over ([`enter`]); none did by the next frame, it goes.
		app.ui.after(0.0, |app: &mut Tern| {
			if app
				.tabcard
				.shown
				.as_ref()
				.is_some_and(|s| !live(app, s.host))
			{
				app.tabcard.hover = None;
				close(app);
			}
		});
		return;
	}
	draw(app);
}

/// Takes what the load sessions measured (they wake the window as process
/// replies) and shows it.
pub fn poll(app: &mut Tern) {
	let card = &mut app.tabcard;
	if card.measures.is_empty() {
		return;
	}
	let mut load: Option<Load> = None;
	let mut slowed = false;
	for m in &mut card.measures {
		let Some((seq, loads)) = m.session.latest() else {
			continue;
		};
		if seq > 1 && m.every != EVERY {
			m.every = EVERY;
			slowed = true;
		}
		let sum = load.get_or_insert(Load { cpu: None, memory: 0, cores: 0, total: 0 });
		sum.cores += loads.cores;
		sum.total += loads.memory;
		for pane in loads.panes {
			sum.memory += pane.memory;
			if let Some(share) = pane.cpu {
				*sum.cpu.get_or_insert(0.0) += share;
			}
		}
	}
	if slowed {
		card.measured = None;
	}
	if slowed || load != card.load {
		card.load = load;
		draw(app);
	}
}

/// Moves the sessions measuring on `host` to its new connection `client`
/// ([`super::reconnect`]).
pub fn reattach(app: &mut Tern, host: HostId, client: &Client) {
	for m in &mut app.tabcard.measures {
		if m.host == host {
			m.session.reattach(client);
		}
	}
}

/// The pointer entered a tab's row: its card shows once it rests there, at
/// once while another shows or just hid. A row its list rebuilt under the
/// pointer takes over the same tab's card.
fn enter(app: &mut Tern, hover: Hover) {
	let card = &mut app.tabcard;
	if card.silenced == Some(hover.node) || card.hover.as_ref().is_some_and(|h| h.node == hover.node)
	{
		return;
	}
	if let Some(shown) = &mut card.shown
		&& card.hover.as_ref().is_some_and(|h| h.tab == hover.tab)
	{
		let node = hover.node;
		let old = std::mem::replace(&mut shown.host, node);
		// The card that shows stays: the rebuilt row's arrival is no press.
		let dismissals = card
			.hover
			.as_ref()
			.map_or(hover.dismissals, |h| h.dismissals);
		card.hover = Some(Hover { dismissals, ..hover });
		if live(app, old) {
			HoverWatch::<NodeId>::suppress_tooltip(&mut app.ui, old, false);
		}
		HoverWatch::<NodeId>::suppress_tooltip(&mut app.ui, node, true);
		draw(app);
		return;
	}
	let warm = card.shown.is_some() || app.ui.now < card.warm_until;
	forget(app);
	app.tabcard.hover = Some(hover);
	if warm {
		open(app, true);
	} else {
		app.tabcard.timer = Some(app.ui.after(DELAY_MS, |app: &mut Tern| {
			app.tabcard.timer = None;
			open(app, false);
		}));
	}
}

/// The pointer left row `node`: its card hides, unless its list rebuilt it
/// (the new row takes over, [`enter`]).
fn leave(app: &mut Tern, node: NodeId) {
	let card = &mut app.tabcard;
	if card.silenced == Some(node) {
		card.silenced = None;
	}
	if card.hover.as_ref().is_some_and(|h| h.node == node) && live(app, node) {
		forget(app);
	}
}

/// Shows the card of the tab under the pointer (`warm`: at once, without
/// rising in) and starts measuring it.
fn open(app: &mut Tern, warm: bool) {
	let Some((node, dismissals)) = app.tabcard.hover.as_ref().map(|h| (h.node, h.dismissals)) else {
		return;
	};
	if app.ui.input().dismissals() != dismissals {
		app.tabcard.silenced = Some(node);
		return;
	}
	if !live(app, node) || super::menus::is_open(app) {
		return;
	}
	let ui = &mut app.ui;
	let body = ui.body();
	let root = ui!(ui, body => <div class="tbc" role="tooltip" aria-hidden="true"/>).root;
	ui.toggle_class(root, "warm", warm);
	// Over a browser block's native page too.
	ui.set_native_hole(root, true);
	HoverWatch::<NodeId>::suppress_tooltip(ui, node, true);
	let at = Vec2::new(f32::NAN, f32::NAN);
	app.tabcard.shown = Some(Shown { root, host: node, drawn: None, at });
	draw(app);
}

/// Hides the card showing and stops measuring; the next card shows at once
/// for [`WARM_MS`].
fn close(app: &mut Tern) {
	let card = &mut app.tabcard;
	card.measures.clear();
	card.measured = None;
	card.load = None;
	let Some(shown) = card.shown.take() else {
		return;
	};
	card.warm_until = app.ui.now + WARM_MS;
	if app.ui.contains(shown.root) {
		app.ui.remove(shown.root);
	}
	if live(app, shown.host) {
		HoverWatch::<NodeId>::suppress_tooltip(&mut app.ui, shown.host, false);
	}
}

/// Forgets the tab under the pointer: its card hides, or will not show.
fn forget(app: &mut Tern) {
	app.tabcard.hover = None;
	if let Some(timer) = app.tabcard.timer.take() {
		app.ui.cancel_timer(timer);
	}
	close(app);
}

/// Draws what the card shows now, when that changed; a closed tab's card
/// goes. Where it sits is [`fit`]'s, once the frame is laid out: reading
/// geometry here would force style and layout in the middle of a render.
fn draw(app: &mut Tern) {
	let Some(hover) = app.tabcard.hover.clone() else {
		return;
	};
	if app.tabcard.shown.is_none() {
		return;
	}
	if app.tabcard.measured != Some(app.session.version) {
		measure(app, hover.tab);
	}
	let Some(content) = content(app, &hover) else {
		forget(app);
		return;
	};
	let Tern { ui, tabcard, .. } = app;
	let Some(shown) = &mut tabcard.shown else {
		return;
	};
	if shown.drawn.as_ref() != Some(&content) {
		paint(ui, shown.root, &content);
		shown.drawn = Some(content);
	}
}

/// Keeps the card showing beside its row, from the frame's layout
/// ([`stencil_window::Doc::fit`]): after the strip followed its scroll, so
/// it reads where the row ends up. Writes only when the spot moved.
pub fn fit(app: &mut Tern) {
	let Some((root, host, list)) = app
		.tabcard
		.shown
		.as_ref()
		.zip(app.tabcard.hover.as_ref())
		.map(|(s, h)| (s.root, s.host, h.list))
	else {
		return;
	};
	if !live(app, host) || !app.ui.contains(root) {
		return;
	}
	let dock = super::dock::rect(app);
	let Tern { ui, tabcard, .. } = app;
	let Some(shown) = &mut tabcard.shown else {
		return;
	};
	let at = spot(ui, root, host, list, dock);
	if at != shown.at {
		ui.style(shown.root)
			.set(Property::Left, at.x)
			.set(Property::Top, at.y);
		shown.at = at;
	}
}

/// What tab `hover.tab`'s card shows now; `None` once the tab closed.
fn content(app: &Tern, hover: &Hover) -> Option<Content> {
	let s = &app.session;
	let tab = s.tabs.iter().find(|t| t.id == hover.tab)?;
	let panes = tab
		.blocks()
		.into_iter()
		.filter_map(|id| s.pane(id))
		.map(|p| {
			let card = Card::of(s, p);
			(card, card.beside(p.label()))
		})
		.collect();
	Some(Content {
		name: super::tabbar::tab_name(s, &app.plugins, tab),
		keys: hover.keys.clone(),
		panes,
		limits: tab.limits,
		measuring: !app.tabcard.measures.is_empty(),
		load: app.tabcard.load,
	})
}

/// Fills card `root` with `c` afresh.
fn paint(ui: &mut Ui<Tern>, root: NodeId, c: &Content) {
	ui.clear_children(root);
	let mut keys = Some(c.keys.as_str()).filter(|k| !k.is_empty());
	if let Some(name) = &c.name {
		let head =
			ui!(ui, root => <div class="tbc-head"><span class="tbc-name">{name.clone()}</span></div>)
				.root;
		caps(ui, head, keys.take());
	}
	for (card, label) in &c.panes {
		let row = ui!(ui, root => <div class="tbc-pane"/>).root;
		deck::mount(ui, row, &Deck { cards: vec![*card], axis: None, pips: 0 }, None);
		ui!(ui, row => <span class="tbc-label">{label.clone()}</span>);
		caps(ui, row, keys.take());
	}
	if !c.measuring {
		return;
	}
	let row = ui!(ui, root => <div class="tbc-load"/>).root;
	let (cpu_share, memory) = shares(c);
	let cpu = c
		.load
		.and_then(|l| l.cpu)
		.map_or_else(|| String::from("–"), cpu_text);
	let memory_text = c
		.load
		.map_or_else(|| String::from("–"), |l| units::size(l.memory));
	figure(ui, row, Icon::Cpu, cpu, cpu_share);
	figure(ui, row, Icon::Ram, memory_text, memory);
}

/// CPU in percent of one core: one decimal below 10 %, whole above.
fn cpu_text(cpu: f32) -> String {
	if cpu < 10.0 {
		format!("{}%", units::share(cpu))
	} else {
		format!("{cpu:.0}%")
	}
}

/// Appends shortcut `keys`' keycaps to `row`, when there are any.
fn caps(ui: &mut Ui<Tern>, row: NodeId, keys: Option<&str>) {
	if let Some(keys) = keys {
		let caps = Kbds::default().keys(&shortcut_keys(keys)).mount(ui, row);
		ui.add_class(caps, "tbc-keys");
	}
}

/// Appends one figure to the load row: `icon`, `text` and a gauge filled to
/// `share` of what the tab may use, warning and alarming past [`LEVELS`].
fn figure(ui: &mut Ui<Tern>, row: NodeId, icon: Icon, text: String, share: Option<f32>) {
	let r = ui!(ui, row =>
		<span class="tbc-fig">
			<span class="tbc-ico">{icon}</span>
			<span class="tbc-v">{text}</span>
			<span class="tbc-g"><span ref=fill class="tbc-gf"/></span>
		</span>
	);
	let share = share.unwrap_or(0.0).clamp(0.0, 1.0);
	ui.style(r.fill).var("--v", share);
	if share >= LEVELS.1 {
		ui.set_attr(r.root, "data-level", "bad");
	} else if share >= LEVELS.0 {
		ui.set_attr(r.root, "data-level", "warn");
	}
}

/// The shares of what the tab may use that its CPU and memory fill: of its
/// resource limits, else of the machines; `None` until measured.
#[expect(clippy::cast_precision_loss, reason = "a gauge's share")]
fn shares(c: &Content) -> (Option<f32>, Option<f32>) {
	let Some(load) = c.load else {
		return (None, None);
	};
	let cores = c
		.limits
		.cpus
		.map_or(load.cores as f32, |n| f32::from(n.get()));
	let cpu = load.cpu.filter(|_| cores > 0.0).map(|cpu| {
		if cpu >= HOT_CPU {
			1.0
		} else {
			cpu / (100.0 * cores)
		}
	});
	let room = c
		.limits
		.memory_mib
		.map_or(load.total, |mib| u64::from(mib.get()) << 20);
	let memory = (room > 0).then_some(load.memory as f32 / room as f32);
	(cpu, memory)
}

/// Where card `root` goes beside row `host` (CSS px at its zoom): under a
/// strip's tab, right of a vertical list's row, inside the window. Reads
/// layout: call it from [`fit`], where it is current.
fn spot(ui: &mut Ui<Tern>, root: NodeId, host: NodeId, list: List, dock: Option<Rect>) -> Vec2 {
	let anchor = ui.rect(host);
	// Lays the card out.
	ui.rect(root);
	let size = ui.box_size(root);
	let view = ui.viewport;
	let (x, y) = match list {
		List::Bar => {
			let bounds = Rect::from_origin_size(Vec2::ZERO, view);
			let (target, gap, side) = match dock {
				Some(dock) => (Rect::new(anchor.x, dock.y, anchor.w, dock.h), GAP + 2.0, Side::Above),
				None => (anchor, GAP, Side::Below),
			};
			let placed = place(target, [size.w, size.h].into(), bounds, gap, EDGE, side);
			(placed.x, placed.y)
		},
		List::Vertical => (
			(anchor.x + anchor.w + GAP)
				.min(view.w - size.w - EDGE)
				.max(EDGE),
			anchor.y.min(view.h - size.h - EDGE).max(EDGE),
		),
	};
	let zoom = ui.current_zoom(root);
	Vec2::new(x / zoom, y / zoom)
}

/// Measures tab `tab`'s terminals: one session per host they run on, each
/// told the panes there and its interval (unchanged runs send nothing).
fn measure(app: &mut Tern, tab: u64) {
	let Tern { session: s, tabcard, .. } = app;
	tabcard.measured = Some(s.version);
	let mut hosts: Vec<(HostId, Vec<u64>)> = Vec::new();
	let blocks = s.tabs.iter().find(|t| t.id == tab).map(|t| t.blocks());
	for id in blocks.into_iter().flatten() {
		if s.pane(id).is_none_or(|p| p.term.is_none()) {
			continue;
		}
		let host = hosts::host_of(id);
		if let Some((_, panes)) = hosts.iter_mut().find(|(h, _)| *h == host) {
			panes.push(hosts::native(id));
		} else {
			hosts.push((host, vec![hosts::native(id)]));
		}
	}
	let measures = &mut tabcard.measures;
	measures.retain(|m| hosts.iter().any(|&(h, _)| h == m.host));
	for (host, panes) in hosts {
		if !measures.iter().any(|m| m.host == host)
			&& let Some(client) = s.screen_client(host).filter(|c| c.runs_load())
		{
			measures.push(Measure { host, session: client.load_session(), every: FIRST });
		}
		if let Some(m) = measures.iter().find(|m| m.host == host) {
			m.session.run(true, m.every, panes);
		}
	}
}

/// Whether row `node` is still in the document.
fn live(app: &Tern, node: NodeId) -> bool {
	app.ui.contains(node) && app.ui.is_attached(node)
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// A render with the card showing reads no layout (that would force
	/// style and layout in the middle of it); the frame's fit puts the card
	/// beside its tab.
	#[test]
	fn a_sync_leaves_placing_the_card_to_the_frame() {
		let mut app = Tern::new(Session::new(Settings::default(), PathBuf::from("/tmp"), true));
		app.ui.set_viewport(1280.0, 800.0, 1.0);
		app.render();
		stencil_window::update(&mut app, 0.0);
		let row = app.ui.query_all("#tabbar .tt").unwrap()[0];
		let tab = app.session.tabs[0].id;
		let dismissals = app.ui.input().dismissals();
		app.tabcard.hover =
			Some(Hover { tab, node: row, keys: String::new(), list: List::Bar, dismissals });
		open(&mut app, true);
		stencil_window::update(&mut app, 100.0);
		let body = app.ui.body();
		app.ui.style(body).set(Property::Opacity, 0.99);
		let flushes = app.ui.flush_times().flushes;
		sync(&mut app);
		assert_eq!(app.ui.flush_times().flushes, flushes, "the sync laid nothing out");
		stencil_window::update(&mut app, 200.0);
		let card = app.tabcard.shown.as_ref().expect("the card shows").root;
		let (r, under) = (app.ui.rect(card), app.ui.rect(row));
		assert!(r.w > 0.0 && r.h > 0.0, "{r:?}");
		assert!(r.y >= under.y + under.h || r.y + r.h <= under.y, "{r:?} beside {under:?}");
		assert!(r.x < under.x + under.w && r.x + r.w > under.x, "{r:?} over {under:?}");
	}
}
