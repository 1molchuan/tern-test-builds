//! The phone shell: Tern on an iPhone.
//!
//! The iOS client ([`CLIENT`], the web client in a phone's or tablet's
//! browser, or any window a scenario's `phone on` makes one) under
//! [`COMPACT`] px wide trades its layout's chrome for a phone's
//! (`html.tn-phone`, `styles/phone.css`; no `lay-*` class applies meanwhile
//! and [`super::shell::layout`] is `None`):
//!
//! - **The top bar** (`#tn-ph-top`): the menu button, wearing the active tab's
//!   Deck icon, which opens the drawer; the active tab's title, under it for
//!   [`SUB_MS`] after it changes where its focused pane is (its directory, or
//!   the command it runs beside a live dot), a press on them opening the tab's
//!   menu; Find, Run a command (`/`, the palette), the bell (the inbox badge,
//!   moved here from `#tabbar`) and New tab. It is the status line's home: pane
//!   headers leave the directory to it. The software keyboard up (the window
//!   short of 520 px), it slims to the title.
//! - **No bar at the bottom**: `#tabbar` hides, and the panes run to the
//!   window's foot, where a chat's composer sits.
//! - **The drawer** (`#tn-drawer`), the sidebar, lying under the window
//!   (`#tn-ph-win`: the top bar, the panes and a scrim, one card), which slides
//!   aside by the drawer's width to show it, shrinking a little ([`SHRINK`])
//!   and rounding its corners ([`ROUND`]) as it goes (X's navigation), while
//!   the drawer comes from a little behind ([`DEPTH`]) and the scrim dims the
//!   card. It holds who and where you are (the Stencil account's picture or the
//!   host's initial, the host, `@user` there and the connection), the counts
//!   (tabs, sessions, running), then the host's sessions, each heading its tabs
//!   (Deck icon, title, directory; the active one marked), a split tab's panes
//!   under it: a press on a tab shows it, on a pane focuses it, on a session's
//!   head switches to it, its `+` opens a tab there; a long press opens the
//!   tab's menu. Then New session, Parked panes (while any are), Hosts, Files,
//!   Settings, and the appearance switch at its foot. The avatar opens it; the
//!   scrim, Esc or choosing a row closes it. A finger pulls it in from the left
//!   edge (`#tn-ph-edge`) and pushes it back out (a sideways drag on it or the
//!   scrim), following 1:1; let go, it settles by how far it is out and how
//!   fast it moved ([`FLING`]); cancellation keeps its prior open state. On
//!   Android, the system owns its reserved Back edges: completing Back toggles
//!   the drawer after the keyboard and other transients dismiss.
//! - **One pane at a time**: a split tab shows its focused pane over the whole
//!   stage, as a zoom would (`stage`); the drawer reaches the others. The
//!   parked panes' pile, which would cover a chat's composer, hides.
//! - **Connect your computer** (`.tn-hello`): a device that runs no programs of
//!   its own (iOS) shows, until a host is added, how to connect one — Connect
//!   from mobile's code on the computer, scanned with the Camera — and a way to
//!   add a host by address, in place of a terminal that can't start.
//! - **Settings** cover the window as a stack
//!   ([`stencil_kit::prefs::set_stacked`]): the pages as a list, each one
//!   pushed with a back arrow.
//!
//! The bell and the settings sheet move into place when the shell comes and
//! back when it goes ([`apply`]), so each keeps its one set of handlers.

use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use stencil_harness::{CommandError, Settle};
use stencil_kit::{DotState, StatusDot};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, ImageKey, Key, NodeId, PointerButton, Retention, TimerId,
	css::{Property as P, TransformFn},
	ui,
};
use stencil_window::grammar::{Grammar, OnOff};

use super::{
	Tern, account,
	commands::Command,
	deck::{self, Card, Deck},
	hosts, inbox, menus, palette, place, prefs, stage,
	tabbar::{self, TabRow},
};
use crate::{
	session::{Pane, hosts::HostState, place::Place},
	settings::ThemePref,
};

/// Whether this build is the phone client: its compact windows take the
/// shell.
const CLIENT: bool = cfg!(any(target_os = "ios", target_os = "android"));
/// Whether this build runs no programs of its own
/// ([`crate::limits::this_room`]): its sessions wait for a host.
const HOSTLESS: bool = cfg!(any(target_os = "ios", target_os = "android"));
/// The widest window that takes the shell (px): an iPhone in portrait, an
/// iPad's Slide Over.
const COMPACT: f32 = 600.0;
/// How far behind its place the drawer waits under the window, as a
/// fraction of its width (the `-0.3` in `phone.css`): it follows the window
/// out, a little slower.
const DEPTH: f32 = 0.3;
/// How much the window shrinks as it slides off the drawer (the `0.9` scale
/// in `phone.css`).
const SHRINK: f32 = 0.1;
/// How round the window's corners get once it slid off (px; `phone.css`).
const ROUND: f32 = 36.0;
/// How long the top bar shows where the pane is after it changed (ms);
/// then only the title stays.
const SUB_MS: f64 = 1600.0;
/// How fast a released drag must move to settle the way it went, however far
/// out the drawer is (px/ms).
const FLING: f32 = 0.35;
/// How far back (ms) a drag's moves give its speed as it lets go, as a
/// `UIKit` pan's velocity does: a finger slowing in its last moves before it
/// lifts still flings the drawer the way it went.
const VELOCITY_MS: f64 = 100.0;
/// The most moves a drag keeps for its speed (100 ms of a 120 Hz screen's).
const RECENT: usize = 16;
/// How far a press on the open drawer or the scrim travels sideways before
/// it drags the drawer (px).
const SLOP: f32 = 10.0;
/// How long the drawer takes to slide (ms; the transitions in `phone.css`):
/// a closed one hides from assistive tech once it is out of sight.
const SLIDE_MS: f64 = 420.0;

/// The phone shell: whether it shows, its mounted parts and the drawer's
/// state (a field of the app).
#[derive(Default)]
pub struct Phone {
	/// The shell shows (`html.tn-phone`).
	on:       bool,
	/// A scenario (`phone on`), or a touch-first device under the web client,
	/// made this window the phone client.
	client:   bool,
	/// A scenario made it run no programs of its own (`phone no-host`).
	hostless: bool,
	/// `.tn-hello`, the welcome over a session no host runs.
	hello:    NodeId,
	/// Whether it shows.
	greets:   bool,
	/// Its parts that say a host is on its way.
	wait:     Wait,
	/// The host it says is on its way (named), in place of how to connect
	/// one.
	waits:    Option<String>,
	/// The drawer is open.
	open:     bool,
	/// Bumped as the drawer opens or closes, so a late hide leaves a newer
	/// state alone.
	seq:      u32,
	/// What had focus before the drawer opened (it gets it back).
	prev:     Option<NodeId>,
	/// A drag moving the drawer.
	drag:     Option<Drag>,
	/// A press on the open drawer or the scrim that may become a drag.
	press:    Option<[f32; 2]>,
	/// `#tn-ph-win`: the window as one card over the drawer (the top bar,
	/// `#panel` while the shell shows, the scrim).
	win:      NodeId,
	/// The top bar's parts.
	bar:      Bar,
	/// The drawer's parts.
	drawer:   Drawer,
	/// What the top bar last showed.
	topped:   Option<Top>,
	/// Hides the top bar's line under the title ([`SUB_MS`]).
	quiet:    Option<TimerId>,
	/// What the drawer last showed.
	listed:   Option<Sheet>,
}

/// The welcome's parts that say a host is on its way (`.hl-wait`): while
/// one connects, a session no host runs is only waiting for it.
#[derive(Clone, Copy, Default)]
struct Wait {
	/// `.hl-wait`.
	card:  NodeId,
	/// Its title, which names the host.
	title: NodeId,
	/// The card on how to connect a computer, which it stands in for.
	steps: NodeId,
}

/// The top bar's mounted parts.
#[derive(Clone, Copy, Default)]
struct Bar {
	/// The menu button.
	menu:  NodeId,
	/// Where the menu button wears the active tab's Deck icon.
	dk:    NodeId,
	/// The title button (`.ph-head`).
	head:  NodeId,
	/// The tab's title.
	name:  NodeId,
	/// The command running, beside its live dot (`[hidden]` while none).
	run:   NodeId,
	/// The command's words.
	say:   NodeId,
	/// The directory.
	place: NodeId,
	/// The buttons at the bar's end: Find, Run a command, the bell, New tab.
	tools: NodeId,
	/// New tab (the bell goes before it).
	add:   NodeId,
}

/// The drawer's mounted parts.
#[derive(Clone, Copy, Default)]
struct Drawer {
	/// `#tn-drawer`.
	root:   NodeId,
	/// `#tn-ph-scrim`, over the rest of the window.
	scrim:  NodeId,
	/// `#tn-ph-edge`, the strip a finger pulls the drawer in from.
	edge:   NodeId,
	/// The large avatar.
	av:     NodeId,
	/// The host's name.
	host:   NodeId,
	/// `@user` and the connection.
	handle: NodeId,
	/// The counts.
	counts: NodeId,
	/// The sessions, each heading its tabs.
	spaces: NodeId,
	/// The Parked panes row (`[hidden]` while none are).
	parked: NodeId,
	/// Its count.
	pcount: NodeId,
	/// The Hosts row's count.
	hosts:  NodeId,
	/// The appearance switch.
	theme:  NodeId,
}

/// A drag moving the drawer.
#[derive(Clone, Copy, Debug)]
struct Drag {
	/// How far out the drawer was at the press (0 in, 1 out).
	from:   f32,
	/// The pointer's x at the press (viewport px).
	x0:     f32,
	/// The drawer's width (px): a drag across it moves it all the way.
	width:  f32,
	/// How far out it is now.
	at:     f32,
	/// The pointer's recent x positions and when (document ms), oldest
	/// first: the ones up to [`VELOCITY_MS`] before the latest.
	recent: [(f32, f64); RECENT],
	/// How many of `recent` are set.
	len:    usize,
}

/// Who the avatars show: the signed-in Stencil account (its picture once
/// loaded), else the host the current session runs on.
#[derive(Clone, Debug, PartialEq)]
struct Who {
	/// The account's handle, else the host's name.
	name:    String,
	/// The account's picture.
	picture: Option<ImageKey>,
}

/// What the top bar shows.
#[derive(Clone, Debug, PartialEq)]
struct Top {
	/// The active tab's id.
	tab:   Option<u64>,
	/// Its Deck icon.
	deck:  Deck,
	/// The active tab's title (the session's name without a tab).
	title: String,
	/// The focused pane's directory.
	place: Place,
	/// The command it runs, while busy.
	run:   Option<String>,
}

/// What the drawer shows.
#[derive(Clone, Debug, PartialEq)]
struct Sheet {
	/// The avatar's.
	who:    Who,
	/// The host the current session runs on.
	host:   String,
	/// `@user` there, when known.
	user:   Option<String>,
	/// The connection, for a remote host: its words, tone and detail.
	link:   Option<(&'static str, &'static str, String)>,
	/// Whether it offers Retry: a remote host whose link is stalled,
	/// reconnecting or failed.
	retry:  bool,
	/// Tabs, sessions and running panes on the host.
	counts: [usize; 3],
	/// The host's sessions, the current one first.
	spaces: Vec<Space>,
	/// The current session's parked panes.
	parked: usize,
	/// Remote hosts in the window.
	hosts:  usize,
	/// The appearance setting.
	theme:  ThemePref,
}

/// A session in the drawer: its head and its tabs.
#[derive(Clone, Debug, PartialEq)]
struct Space {
	/// Its id.
	id:   u64,
	/// Its name.
	name: String,
	/// It is the current one.
	on:   bool,
	/// Its tabs as the tab lists show them, each with its panes when split.
	tabs: Vec<(TabRow, Vec<PaneItem>)>,
}

/// A split tab's pane in the drawer.
#[derive(Clone, Debug, PartialEq)]
struct PaneItem {
	/// Its id.
	id:    u64,
	/// What it is called ([`crate::session::Pane::label`]).
	label: String,
	/// Its icon.
	card:  Card,
	/// It has its tab's focus.
	on:    bool,
}

/// Mounts the window card (its top bar and scrim; `#panel` joins it while
/// the shell shows), the drawer and the edge strip into `<body>`, hidden
/// until the shell shows.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let win = ui!(ui, body => <div id="tn-ph-win"/>).root;
	let t = ui!(ui, win =>
		<header id="tn-ph-top" aria-label="Tab">
			<button ref=menu class="icon-btn ph-menu" aria-label="Menu" title="Menu"
				aria-haspopup="dialog" aria-expanded="false"
				on:click={|app: &mut Tern, _| toggle(app)}>
				<span ref=dk class="ph-dk"/><i:align-left/>
			</button>
			<button ref=head class="ph-head" aria-haspopup="menu" on:click={head_press}>
				<span class="ph-t"><span ref=name class="ph-nm"/><i:chev/></span>
				<span class="ph-sub">
					<span ref=run class="ph-run" hidden><span ref=say class="ph-say"/></span>
					<span ref=place class="ph-place"/>
				</span>
			</button>
			<span class="ph-sp"/>
			<span ref=tools class="ph-tools">
				<button class="icon-btn ph-find" aria-label="Find" title="Find in this pane"
					on:click={|app: &mut Tern, _| Command::Find.run(app)}><i:search/></button>
				<button class="icon-btn ph-cmd" aria-label="Run a command" title="Run a command…"
					on:click={|app: &mut Tern, _| palette::open(app)}><i:slash/></button>
				<button ref=add class="icon-btn ph-add" aria-label="New tab" title="New tab"
					on:click={|app: &mut Tern, _| Command::NewTab.run(app)}><i:plus/></button>
			</span>
		</header>
	);
	// Scrolling a pane must not rasterize the phone's unchanged vector
	// chrome again. Its own updates still damage this small retained canvas.
	ui.set_retention(t.root, Retention::FRAGMENT);
	let dot = StatusDot::new(DotState::Live)
		.title("Running")
		.mount(ui, t.run)
		.root;
	ui.insert_before(t.run, dot, Some(t.say));
	let scrim = ui!(ui, win =>
		<div id="tn-ph-scrim" aria-hidden="true" on:click={|app: &mut Tern, _| close(app)}
			on:pointerdown={press} on:pointermove={press_move} on:pointerup={release}
			on:pointercancel={cancel}/>
	)
	.root;
	let d = ui!(ui, body =>
		<aside id="tn-drawer" role="dialog" aria-modal="true" aria-label="Menu" tabindex="-1"
			aria-hidden="true" hidden on:keydown={drawer_key}
			on:pointerdown={press} on:pointermove={press_move} on:pointerup={release}
			on:pointercancel={cancel}>
			<header class="dw-me">
				<span ref=av class="dw-av" aria-hidden="true"/>
				<span ref=host class="dw-host"/>
				<span ref=handle class="dw-handle"/>
				<span ref=counts class="dw-counts"/>
			</header>
			<nav class="dw-nav" aria-label="Menu">
				<div ref=spaces class="dw-spaces"/>
				<button class="dw-row dw-new" on:click={|app: &mut Tern, _| run(app, Command::NewSession)}>
					<i:stack/><span class="lbl">"New session"</span>
				</button>
				<div class="dw-sep"/>
				<button ref=parked class="dw-row" hidden
					on:click={|app: &mut Tern, _| run(app, Command::ParkedPanes)}>
					<i:cards/><span class="lbl">"Parked panes"</span><span ref=pcount class="meta"/>
				</button>
				<button class="dw-row" on:click={|app: &mut Tern, _| run(app, Command::SwitchHost)}>
					<i:server/><span class="lbl">"Hosts"</span><span ref=hosts class="meta"/>
				</button>
				<button class="dw-row" on:click={|app: &mut Tern, _| run(app, Command::Files)}>
					<i:files/><span class="lbl">"Files"</span>
				</button>
				<button class="dw-row" on:click={|app: &mut Tern, _| {
					close(app);
					prefs::open(app, None);
				}}>
					<i:gear/><span class="lbl">"Settings"</span>
				</button>
			</nav>
			<footer class="dw-foot">
				<button ref=theme class="dw-theme" on:click={|app: &mut Tern, _| {
					app.session.cycle_theme();
					app.render();
				}}/>
				<span class="dw-ver">{format!("Tern {}", crate::VERSION)}</span>
			</footer>
		</aside>
	);
	// The drawer translates as one surface; its text and vector icons only
	// need rasterizing when the account, sessions or selection change.
	ui.set_retention(d.root, Retention::FRAGMENT);
	stencil_kit::focus::contain(ui, d.root);
	// The strip a finger pulls the drawer in from.
	let edge = ui!(ui, body =>
		<div id="tn-ph-edge" aria-hidden="true" on:pointerdown={edge_down}
			on:pointermove={press_move} on:pointerup={release} on:pointercancel={cancel}/>
	);
	let panel = app.regions.panel;
	let step = if stencil_platform::camera::SUPPORTED {
		"Tap Scan code and point this device at the code."
	} else {
		"Point this device's Camera at the code and open it in Tern."
	};
	let hello = ui!(ui, panel =>
		<section class="tn-hello" aria-labelledby="tn-hello-t" hidden>
			<div ref=wait class="hl-card hl-wait" role="status" hidden>
				<span class="hl-ring" aria-hidden="true"><span class="hl-mark"><i:tern/></span></span>
				<h1 ref=wait_t id="tn-hello-w" class="hl-t">"Connecting…"</h1>
				<p class="hl-lead">"Your sessions show here as soon as it answers."</p>
			</div>
			<div ref=card class="hl-card">
				<span class="hl-mark" aria-hidden="true"><i:tern/></span>
				<h1 id="tn-hello-t" class="hl-t">"Connect your computer"</h1>
				<p class="hl-lead">"Tern here runs the sessions on your computer."</p>
				<ol class="hl-steps">
					<li><span class="hl-n">"1"</span><span>"On your computer, open Tern and choose "<b>"Connect from mobile…"</b>" in the command palette."</span></li>
					<li><span class="hl-n">"2"</span><span>{step}</span></li>
				</ol>
				<button ref=scan class="btn accent hl-add" on:click={|app: &mut Tern, _| {
					#[cfg(not(target_arch = "wasm32"))]
					super::scan::open(app);
					#[cfg(target_arch = "wasm32")]
					let _ = app;
				}}>
					<i:scan-qr/>"Scan code"
				</button>
				<button class="btn hl-add" on:click={|app: &mut Tern, _| Command::AddRemoteHost.run(app)}>
					<i:server/>"Add a host by address"
				</button>
			</div>
		</section>
	);
	ui.set_attr(hello.scan, "hidden", !stencil_platform::camera::SUPPORTED);
	app.phone.wait = Wait { card: hello.wait, title: hello.wait_t, steps: hello.card };
	let hello = hello.root;
	app.phone.hello = hello;
	app.phone.win = win;
	app.phone.bar = Bar {
		menu:  t.menu,
		dk:    t.dk,
		head:  t.head,
		name:  t.name,
		run:   t.run,
		say:   t.say,
		place: t.place,
		tools: t.tools,
		add:   t.add,
	};
	app.phone.drawer = Drawer {
		root: d.root,
		scrim,
		edge: edge.root,
		av: d.av,
		host: d.host,
		handle: d.handle,
		counts: d.counts,
		spaces: d.spaces,
		parked: d.parked,
		pcount: d.pcount,
		hosts: d.hosts,
		theme: d.theme,
	};
}

/// Whether the phone shell shows.
pub const fn on(app: &Tern) -> bool {
	app.phone.on
}

/// Whether the window is the touch-first phone client (the iOS app, the web
/// client in a phone's or tablet's browser, or a window a scenario's
/// `phone on` made one), at any width.
pub const fn client(app: &Tern) -> bool {
	CLIENT || app.phone.client
}

/// Makes the web client the phone client when its browser runs on a
/// touch-first device (`touch_first`); a desktop browser keeps the desktop's
/// layout and rules.
#[cfg(target_arch = "wasm32")]
pub const fn touch_first(app: &mut Tern, touch_first: bool) {
	app.phone.client = touch_first;
}

/// Whether the window should show the shell: a phone client's, at most
/// [`COMPACT`] px wide.
fn wanted(app: &Tern) -> bool {
	let width = app.ui.viewport.w;
	(CLIENT || app.phone.client) && width > 0.0 && width <= COMPACT
}

/// Turns the shell on or off as the window's width and the client call for it.
///
/// `html.tn-phone`, the bell into the top bar and the settings sheet over the
/// whole window, or back. Runs before the views sync (they read [`on`]).
pub fn apply(app: &mut Tern) {
	let on = wanted(app);
	if on == app.phone.on {
		return;
	}
	tracing::debug!(on, "phone shell");
	if !on {
		end_drag(app);
		set_open(app, false);
	}
	app.phone.on = on;
	app.phone.topped = None;
	app.phone.listed = None;
	let html = app.ui.root();
	app.ui.toggle_class(html, "tn-phone", on);
	// The panes join the window card, under its top bar, or go back to their
	// place in `<body>` (before the ambient band).
	let panel = app.regions.panel;
	if on {
		let win = app.phone.win;
		let first = app.ui.children(win).first().copied();
		app.ui.insert_before(win, panel, first);
	} else {
		let body = app.ui.body();
		let band = app
			.ui
			.query_all("#tn-band")
			.ok()
			.and_then(|n| n.first().copied());
		app.ui.insert_before(body, panel, band);
	}
	if let Some(bell) = inbox::badge_button(app) {
		if on {
			let Bar { tools, add, .. } = app.phone.bar;
			app.ui.insert_before(tools, bell, Some(add));
		} else {
			let strip = tabbar::strip(app);
			app.ui.append(strip, bell);
		}
	}
	let sheet = prefs::root(app);
	let to = if on { app.ui.body() } else { app.stage.root() };
	app.ui.append(to, sheet);
}

/// Shows the welcome while the current session waits for a host this device
/// can't be ([`HOSTLESS`]): the session is this device's, which runs nothing.
/// While a host is on its way ([`crate::session::Session::arriving`]: the
/// one a relaunch reconnects to, or one just added) it says so, its sessions
/// showing once it attaches, instead of how to connect a computer.
fn sync_hello(app: &mut Tern) {
	let greets = (HOSTLESS || app.phone.hostless)
		&& app.session.current_host() == crate::session::hosts::LOCAL;
	if greets != app.phone.greets {
		app.phone.greets = greets;
		let hello = app.phone.hello;
		app.ui.set_attr(hello, "hidden", !greets);
	}
	let waits = app
		.session
		.arriving()
		.filter(|_| greets)
		.map(|h| h.name.clone());
	if waits == app.phone.waits {
		return;
	}
	let Wait { card, title, steps } = app.phone.wait;
	let ui = &mut app.ui;
	ui.set_attr(card, "hidden", waits.is_none());
	ui.set_attr(steps, "hidden", waits.is_some());
	ui.set_attr(
		app.phone.hello,
		"aria-labelledby",
		if waits.is_some() {
			"tn-hello-w"
		} else {
			"tn-hello-t"
		},
	);
	if let Some(name) = &waits {
		ui.set_text(title, &format!("Connecting to {name}…"));
	}
	app.phone.waits = waits;
}

/// Re-renders once the window crossed [`COMPACT`] (each frame: a rotation,
/// a resize, Slide Over).
pub fn follow(app: &mut Tern) {
	if wanted(app) != app.phone.on {
		app.render();
	}
}

/// Syncs the top bar and, while it shows, the drawer (after the tab bar,
/// whose rows name the active tab); the drawer closes as the palette, the
/// settings or the inbox take the screen.
pub fn sync(app: &mut Tern) {
	sync_hello(app);
	if !app.phone.on {
		return;
	}
	sync_top(app);
	if app.phone.open && (palette::is_open(app) || prefs::is_open(app) || inbox::is_open(app)) {
		app.phone.prev = None;
		set_open(app, false);
	}
	if app.phone.open || app.phone.drag.is_some() {
		sync_drawer(app);
	}
}

// ------------------------------------------------------------------ the top
// bar

/// Who the avatars show: you — the signed-in Stencil account, else whom you
/// act as on the current host, else that host.
fn who(app: &Tern) -> Who {
	let s = &app.session;
	let host = s.host(s.current_host());
	let name = account::signed_in_as(app).map_or_else(
		|| {
			host
				.and_then(|h| h.identity.as_ref())
				.map(|i| i.acting().user.clone())
				.or_else(|| host.map(|h| h.name.clone()))
				.unwrap_or_default()
		},
		str::to_owned,
	);
	Who { name, picture: app.picture.shown() }
}

/// Paints avatar `node` for `who`: the picture, else the initial on the
/// name's gradient.
fn paint(app: &mut Tern, node: NodeId, who: &Who) {
	let ui = &mut app.ui;
	ui.set_text(node, &hosts::initial(&who.name));
	ui.style(node)
		.text(P::Background, &stencil_kit::avatar_background(&who.name));
	ui.clear_painted(node);
	ui.remove_class(node, "has-img");
	if who.picture.is_some() {
		app.picture.paint(ui, node);
	}
}

/// Shows the active tab and where its focused pane is.
fn sync_top(app: &mut Tern) {
	let s = &app.session;
	let status = tabbar::status(s, &app.plugins);
	let tab = s.tab();
	let top = Top {
		tab:   tab.map(|t| t.id),
		deck:  tab.map_or_default(|t| Deck::of(s, t)),
		title: tabbar::active_title(app).unwrap_or_else(|| s.current_space().name.clone()),
		place: status.place,
		run:   status.running.filter(|_| status.busy),
	};
	let was = app.phone.topped.take();
	if was.as_ref() == Some(&top) {
		app.phone.topped = was;
		return;
	}
	let b = app.phone.bar;
	if was
		.as_ref()
		.is_none_or(|w| w.deck != top.deck || w.tab != top.tab)
	{
		// The same tab's cards slide; another tab's icon just shows.
		let before = was.as_ref().filter(|w| w.tab == top.tab).map(|w| &w.deck);
		app.ui.clear_children(b.dk);
		let decked = top.tab.is_some();
		if decked {
			deck::mount(&mut app.ui, b.dk, &top.deck, before);
		}
		app.ui.toggle_class(b.menu, "decked", decked);
	}
	if was
		.as_ref()
		.is_none_or(|w| w.title != top.title || w.place != top.place || w.run != top.run)
	{
		flash_sub(app);
	}
	let ui = &mut app.ui;
	ui.set_text(b.name, &top.title);
	ui.set_attr(b.head, "title", format!("{} · Tab options", top.title));
	ui.set_attr(b.head, "aria-label", format!("{}, tab options", top.title));
	if let Some(line) = &top.run {
		ui.remove_attr(b.run, "hidden");
		ui.set_text(b.say, line);
		ui.set_attr(b.run, "title", line.clone());
		ui.set_attr(b.place, "hidden", true);
	} else {
		ui.set_attr(b.run, "hidden", true);
		ui.remove_attr(b.place, "hidden");
		place::path(ui, b.place, &top.place.label);
		ui.set_attr(b.place, "title", top.place.path.clone());
	}
	app.phone.topped = Some(top);
}

/// Shows the line under the top bar's title for [`SUB_MS`], then folds it
/// away.
fn flash_sub(app: &mut Tern) {
	let head = app.phone.bar.head;
	app.ui.remove_class(head, "quiet");
	if let Some(timer) = app.phone.quiet.take() {
		app.ui.cancel_timer(timer);
	}
	app.phone.quiet = Some(app.ui.after(SUB_MS, move |app: &mut Tern| {
		app.phone.quiet = None;
		app.ui.add_class(head, "quiet");
	}));
}

/// A click on the title: the tab's menu under the bar, or closing it.
fn head_press(app: &mut Tern, ev: &mut Event) {
	if app.session.tab().is_none() {
		return;
	}
	ev.stop();
	let head = app.phone.bar.head;
	let r = app.ui.rect(head);
	menus::tab_menu(app, Some(head), r.x, r.y + r.h + 4.0);
}

// ------------------------------------------------------------------ the drawer

/// What the drawer shows now.
fn sheet(app: &Tern) -> Sheet {
	let s = &app.session;
	let id = s.current_host();
	let host = s.host(id);
	let mut spaces: Vec<Space> = s
		.host_spaces(id)
		.into_iter()
		.map(|sp| Space {
			id:   sp.id,
			name: sp.name.clone(),
			on:   sp.id == s.space,
			tabs: tabbar::tab_rows(app, sp.id)
				.into_iter()
				.map(|row| {
					let panes = panes_of(s, &s.tabs[row.index]);
					(row, panes)
				})
				.collect(),
		})
		.collect();
	// The current session first, the rest in switcher order.
	spaces.sort_by_key(|sp| !sp.on);
	let tabs: Vec<&TabRow> = spaces
		.iter()
		.flat_map(|sp| sp.tabs.iter().map(|(row, _)| row))
		.collect();
	let running = tabs
		.iter()
		.flat_map(|row| s.tabs[row.index].root.leaves())
		.filter(|&pane| s.pane(pane).is_some_and(Pane::busy))
		.count();
	Sheet {
		who: who(app),
		host: host.map_or_default(|h| h.name.clone()),
		user: host
			.and_then(|h| h.identity.as_ref())
			.map(|i| format!("@{}", i.acting().user)),
		link: host.filter(|h| !h.is_local()).map(|h| {
			let (words, tone) = link(&h.state);
			(words, tone, h.state.describe())
		}),
		retry: host.is_some_and(|h| !h.is_local() && h.state.retryable()),
		counts: [tabs.len(), spaces.len(), running],
		spaces,
		parked: s.park().len(),
		hosts: s.hosts().iter().filter(|h| !h.is_local()).count(),
		theme: s.settings.theme,
	}
}

/// Tab `tab`'s panes in reading order, when it is split (none otherwise).
fn panes_of(s: &crate::session::Session, tab: &crate::session::Tab) -> Vec<PaneItem> {
	let leaves = tab.root.leaves();
	if leaves.len() < 2 {
		return Vec::new();
	}
	leaves
		.into_iter()
		.filter_map(|id| s.pane(id))
		.map(|p| PaneItem {
			id:    p.id,
			label: p.label(),
			card:  Card::of(s, p),
			on:    p.id == tab.focus,
		})
		.collect()
}

/// A remote host's connection in a word or two, and its tone (`phone.css`).
const fn link(state: &HostState) -> (&'static str, &'static str) {
	match state {
		HostState::Connected => ("Connected", "ok"),
		HostState::Connecting | HostState::Resuming => ("Connecting…", "wait"),
		HostState::Stalled | HostState::Reconnecting { .. } => ("Reconnecting…", "wait"),
		HostState::Verify(_) => ("Verify its key", "wait"),
		HostState::Failed(_) => ("Disconnected", "bad"),
	}
}

/// Rebuilds the drawer when what it shows changed.
fn sync_drawer(app: &mut Tern) {
	let next = sheet(app);
	if app.phone.listed.as_ref() == Some(&next) {
		return;
	}
	if app
		.phone
		.listed
		.as_ref()
		.is_none_or(|was| was.who != next.who)
	{
		let av = app.phone.drawer.av;
		paint(app, av, &next.who);
	}
	let d = app.phone.drawer;
	let ui = &mut app.ui;
	ui.set_text(d.host, &next.host);
	ui.clear_children(d.handle);
	if let Some(user) = &next.user {
		ui!(ui, d.handle => <span class="dw-user">{user.clone()}</span>);
	}
	if let Some((words, tone, detail)) = &next.link {
		ui!(ui, d.handle => <span class="dw-link" data-tone={*tone} title={detail.clone()}>{*words}</span>);
	}
	if next.retry {
		ui!(ui, d.handle =>
			<button class="dw-retry" title={format!("Reconnect to {}", next.host)}
				on:click={|app: &mut Tern, _| {
					#[cfg(not(target_arch = "wasm32"))]
					app.session.retry_host(app.session.current_host());
					app.render();
				}}>"Retry"</button>
		);
	}
	ui.clear_children(d.counts);
	let [tabs, sessions, running] = next.counts;
	for (n, one, many) in
		[(tabs, "tab", "tabs"), (sessions, "session", "sessions"), (running, "running", "running")]
	{
		ui!(ui, d.counts =>
			<span class="dw-count"><b>{n.to_string()}</b>{if n == 1 { one } else { many }}</span>
		);
	}
	ui.clear_children(d.spaces);
	for space in &next.spaces {
		list_space(ui, d.spaces, space);
	}
	ui.set_attr(d.parked, "hidden", next.parked == 0);
	ui.set_text(d.pcount, next.parked.format_into(&mut std::fmt::NumBuffer::new()));
	ui.set_text(
		d.hosts,
		&if next.hosts > 0 {
			next.hosts.to_string()
		} else {
			String::new()
		},
	);
	let (icon, label) = match next.theme {
		ThemePref::System => (Icon::Monitor, "System"),
		ThemePref::Light => (Icon::Sun, "Light"),
		ThemePref::Dark => (Icon::Moon, "Dark"),
	};
	ui.clear_children(d.theme);
	Component::<Tern>::mount(icon, ui, d.theme);
	ui!(ui, d.theme => <span class="lbl">{label}</span>);
	ui.set_attr(
		d.theme,
		"aria-label",
		format!("Appearance: {label}. Switch to {}", next.theme.next().label()),
	);
	ui.set_attr(d.theme, "title", format!("Appearance: {label}"));
	app.phone.listed = Some(next);
}

/// Mounts session `space` into `host`: its head (a press switches to it, its
/// `+` opens a tab there), then its tabs.
fn list_space(ui: &mut stencil_ui::Ui<Tern>, host: NodeId, space: &Space) {
	let id = space.id;
	let count = space.tabs.len();
	let r = ui!(ui, host =>
		<section class="dw-space" class:on={space.on}>
			<div class="dw-sh">
				<button class="dw-sn" aria-current={if space.on { "true" } else { "false" }}
					on:click={move |app: &mut Tern, _| switch(app, id)}>
					<span class="lbl">{space.name.clone()}</span>
					<span class="meta">{count.to_string()}</span>
				</button>
				<button class="icon-btn dw-sadd" aria-label={format!("New tab in {}", space.name)}
					title={format!("New tab in {}", space.name)}
					on:click={move |app: &mut Tern, _| new_tab_in(app, id)}><i:plus/></button>
			</div>
			<div ref=tabs class="dw-tabs" role="list"/>
		</section>
	);
	if count == 0 {
		ui!(ui, r.tabs => <div class="dw-none">"No tabs"</div>);
	}
	for (row, panes) in &space.tabs {
		let index = row.index;
		// A tab named after its directory says it once.
		let sub = if row.sub == row.title {
			""
		} else {
			row.sub.as_str()
		};
		let t = ui!(ui, r.tabs =>
			<button class="dw-tab" class:on={row.on} role="listitem"
				aria-current={if row.on { "true" } else { "false" }}
				on:click={move |app: &mut Tern, _| show_tab(app, index)}
				on:pointerdown={move |app: &mut Tern, ev: &mut Event| {
					// A long press (a finger's secondary press) or a
					// secondary click: the tab's menu, the tab shown.
					if ev.button == PointerButton::Secondary {
						tabbar::tab_press(app, index, ev);
					}
				}}>
				<span ref=dk class="dw-dk"/>
				<span class="dw-tx">
					<span class="dw-tt">{row.title.clone()}</span>
					<span class="dw-sub">{sub.to_owned()}</span>
				</span>
				<span class="tn-tc" aria-hidden="true"/>
			</button>
		);
		deck::mount(ui, t.dk, &row.deck, None);
		tabbar::color(ui, t.root, row.color);
		let label = if sub.is_empty() {
			row.title.clone()
		} else {
			format!("{}, {sub}", row.title)
		};
		ui.set_attr(t.root, "aria-label", label);
		for pane in panes {
			let id = pane.id;
			let p = ui!(ui, r.tabs =>
				<button class="dw-pane" class:on={pane.on && row.on} role="listitem"
					aria-label={format!("{}, pane of {}", pane.label, row.title)}
					on:click={move |app: &mut Tern, _| show_pane(app, index, id)}>
					<span ref=dk class="dw-dk"/>
					<span class="dw-tt">{pane.label.clone()}</span>
				</button>
			);
			deck::mount(ui, p.dk, &Deck { cards: vec![pane.card], ..Deck::default() }, None);
		}
	}
}

/// Closes the drawer on pane `pane` of tab `index`.
fn show_pane(app: &mut Tern, index: usize, pane: u64) {
	close(app);
	app.session.select_tab(index);
	app.session.focus(pane);
	app.render();
}

/// Closes the drawer on tab `index` (another session's switches to it).
fn show_tab(app: &mut Tern, index: usize) {
	close(app);
	app.session.select_tab(index);
	app.render();
}

/// Closes the drawer on a new tab in session `id`.
fn new_tab_in(app: &mut Tern, id: u64) {
	close(app);
	app.session.switch_space(id);
	app.session.new_tab();
	app.render();
}

/// Opens the drawer, or closes it when open.
fn toggle(app: &mut Tern) {
	if app.phone.open {
		close(app);
	} else {
		open(app);
	}
}

/// Android Back toggles the phone drawer after transient dismissal.
pub fn back(app: &mut Tern) -> bool {
	if !app.phone.on {
		return false;
	}
	app.phone.press = None;
	end_drag(app);
	toggle(app);
	true
}

/// Slides the drawer in, the keyboard in it; transient menus, the palette
/// and the inbox close.
pub fn open(app: &mut Tern) {
	if !app.phone.on || app.phone.open {
		return;
	}
	menus::close(app);
	palette::close(app);
	if inbox::is_open(app) {
		inbox::close(app);
	}
	sync_drawer(app);
	app.phone.prev = app
		.ui
		.focused()
		.filter(|&f| !within(app, f, app.phone.drawer.root));
	set_open(app, true);
	let root = app.phone.drawer.root;
	app.ui.focus(root);
}

/// Slides the drawer out and gives the keyboard back to what had it.
pub fn close(app: &mut Tern) {
	if !app.phone.open {
		return;
	}
	set_open(app, false);
	let prev = app.phone.prev.take();
	stage::return_focus(app, prev);
}

/// Shows the drawer open or closed; a closed one hides from assistive tech
/// and the keyboard once it slid out of sight.
fn set_open(app: &mut Tern, open: bool) {
	app.phone.open = open;
	app.phone.seq = app.phone.seq.wrapping_add(1);
	let (win, d, menu) = (app.phone.win, app.phone.drawer, app.phone.bar.menu);
	let ui = &mut app.ui;
	// Only these four surfaces change. An ancestor state on <html> makes
	// the transcript participate in every drawer transition's restyle.
	for node in [win, d.root, d.scrim, d.edge] {
		ui.toggle_class(node, "tn-dw", open);
	}
	ui.set_attr(menu, "aria-expanded", if open { "true" } else { "false" });
	ui.set_attr(d.root, "aria-hidden", if open { "false" } else { "true" });
	if open {
		ui.remove_attr(d.root, "hidden");
		return;
	}
	if ui
		.focused()
		.is_some_and(|f| f == d.root || ui.ancestors(f).any(|a| a == d.root))
	{
		ui.blur();
	}
	let seq = app.phone.seq;
	app.ui.after(SLIDE_MS, move |app: &mut Tern| {
		if app.phone.seq == seq && !app.phone.open && app.phone.drag.is_none() {
			let root = app.phone.drawer.root;
			app.ui.set_attr(root, "hidden", true);
		}
	});
}

/// Whether `node` is `root` or inside it.
fn within(app: &Tern, node: NodeId, root: NodeId) -> bool {
	node == root || app.ui.ancestors(node).any(|a| a == root)
}

/// Closes the drawer and runs `command` (a row's).
fn run(app: &mut Tern, command: Command) {
	close(app);
	command.run(app);
}

/// Closes the drawer on session `id`.
fn switch(app: &mut Tern, id: u64) {
	close(app);
	app.session.switch_space(id);
	app.render();
}

/// The drawer's own keys: Esc closes it.
fn drawer_key(app: &mut Tern, ev: &mut Event) {
	if ev.key == Some(Key::Escape) && !(ev.mods.primary || ev.mods.secondary || ev.mods.alt) {
		ev.prevent();
		ev.stop();
		close(app);
	}
}

// ------------------------------------------------------------------ dragging

/// The parts a drag moves: the drawer, the scrim, and the window's card.
const fn moving(app: &Tern) -> [NodeId; 3] {
	let d = app.phone.drawer;
	[d.root, d.scrim, app.phone.win]
}

/// A press on the edge strip: the drawer follows the pointer out.
fn edge_down(app: &mut Tern, ev: &mut Event) {
	if !app.phone.on || app.phone.open || ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	app.ui.set_pointer_capture(ev.current);
	begin(app, 0.0, ev);
}

/// A press on the open drawer or the scrim: a drag once it travels sideways
/// toward the edge ([`press_move`]).
fn press(app: &mut Tern, ev: &mut Event) {
	if app.phone.open && ev.button == PointerButton::Primary {
		app.phone.press = Some([ev.x, ev.y]);
	}
}

/// The pointer moving after a press: follows a drag, or starts one from a
/// press that went [`SLOP`] px toward the edge, more across than down.
fn press_move(app: &mut Tern, ev: &mut Event) {
	if app.phone.drag.is_some() {
		follow_drag(app, ev.x, ev.time);
		return;
	}
	let Some([x, y]) = app.phone.press else {
		return;
	};
	let (dx, dy) = (ev.x - x, ev.y - y);
	if dx < -SLOP && dx.abs() > dy.abs() {
		app.phone.press = None;
		app.ui.set_pointer_capture(ev.current);
		begin(app, 1.0, ev);
		if let Some(drag) = &mut app.phone.drag {
			drag.x0 = x;
		}
		follow_drag(app, ev.x, ev.time);
	}
}

/// Starts a drag at `from` (how far out the drawer is).
fn begin(app: &mut Tern, from: f32, ev: &Event) {
	sync_drawer(app);
	let root = app.phone.drawer.root;
	app.ui.remove_attr(root, "hidden");
	for node in moving(app) {
		app.ui.add_class(node, "ph-drag");
	}
	let width = app.ui.rect(root).w.max(1.0);
	let mut drag = Drag { from, x0: ev.x, width, at: from, recent: [(0.0, 0.0); RECENT], len: 0 };
	drag.sample(ev.x, ev.time);
	app.phone.drag = Some(drag);
}

/// Moves the drawer with the pointer at `x` (document time `t`).
fn follow_drag(app: &mut Tern, x: f32, t: f64) {
	let Some(mut drag) = app.phone.drag else {
		return;
	};
	drag.at = (drag.from + (x - drag.x0) / drag.width).clamp(0.0, 1.0);
	drag.sample(x, t);
	app.phone.drag = Some(drag);
	let (at, width) = (drag.at, drag.width);
	let [root, scrim, win] = moving(app);
	let ui = &mut app.ui;
	// The window slides off the drawer as a card, shrinking and rounding;
	// the drawer comes from a little behind.
	ui.style(root)
		.set(P::Transform, TransformFn::translate_x((at - 1.0) * width * DEPTH));
	ui.style(scrim).set(P::Opacity, at);
	let scale = 1.0 - SHRINK * at;
	ui.style(win)
		.set(P::Transform, vec![
			TransformFn::translate_x(at * width),
			TransformFn::Scale(scale, scale, 1.0),
		])
		.text(P::BorderRadius, &format!("{:.1}px", ROUND * at));
}

/// The pointer let go: a drag settles open or closed (by speed past
/// [`FLING`], else by how far out it is); a press that never dragged is
/// forgotten (a tap on the scrim closes on its click).
fn release(app: &mut Tern, _: &mut Event) {
	app.phone.press = None;
	let Some(drag) = app.phone.drag else {
		return;
	};
	end_drag(app);
	match (drag.settles_open(), app.phone.open) {
		(true, false) => open(app),
		(false, true) => close(app),
		_ => {},
	}
}

/// The system took the pointer: keep the state from before the drag, never
/// treat cancellation as a fling. Android may finish a Back gesture next.
fn cancel(app: &mut Tern, _: &mut Event) {
	app.phone.press = None;
	end_drag(app);
}

impl Drag {
	/// Whether letting go leaves the drawer open: the way it moved when
	/// flung past [`FLING`], else whether it is at least half out.
	fn settles_open(&self) -> bool {
		let speed = self.speed();
		if speed.abs() > FLING {
			speed > 0.0
		} else {
			self.at >= 0.5
		}
	}

	/// Records the pointer at `x` at document time `t`, forgetting the moves
	/// more than [`VELOCITY_MS`] before it (and the oldest past [`RECENT`]).
	fn sample(&mut self, x: f32, t: f64) {
		if self.len > 0 && self.recent[self.len - 1].1 >= t {
			self.recent[self.len - 1] = (x, t);
		} else if self.len < RECENT {
			self.recent[self.len] = (x, t);
			self.len += 1;
		} else {
			self.recent.rotate_left(1);
			self.recent[RECENT - 1] = (x, t);
		}
		let stale = self.recent[..self.len]
			.iter()
			.take_while(|&&(_, at)| t - at > VELOCITY_MS)
			.count();
		self.recent.copy_within(stale..self.len, 0);
		self.len -= stale;
	}

	/// How fast it moves (px/ms, positive outward): its travel over the last
	/// [`VELOCITY_MS`], none under a millisecond of it.
	fn speed(&self) -> f32 {
		let moves = &self.recent[..self.len];
		let (Some(&(x0, t0)), Some(&(x1, t1))) = (moves.first(), moves.last()) else {
			return 0.0;
		};
		#[expect(clippy::cast_possible_truncation, reason = "a drag's milliseconds")]
		let dt = (t1 - t0) as f32;
		if dt < 1.0 { 0.0 } else { (x1 - x0) / dt }
	}
}

/// Ends a drag: the drawer and the rest let go of the pointer's offsets and
/// slide from there to where the open state puts them.
fn end_drag(app: &mut Tern) {
	if app.phone.drag.take().is_none() {
		return;
	}
	for node in moving(app) {
		app.ui.remove_class(node, "ph-drag");
		app.ui
			.style(node)
			.clear(P::Transform)
			.clear(P::Opacity)
			.clear(P::BorderRadius);
	}
	if !app.phone.open {
		// Slid back in without opening: out of sight again once it lands.
		set_open(app, false);
	}
}

// ------------------------------------------------------------------ automation

/// What the shell shows (automation state).
pub fn state(app: &Tern) -> Value {
	json!({
		"on": app.phone.on,
		"client": client(app),
		"drawer": app.phone.open,
		"hello": app.phone.greets,
		"connecting": app.phone.waits,
	})
}

/// The phone shell's world command (see `world`).
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Makes the window a client that runs no programs of its own, as the
	/// iOS app is: until a host is added, it offers to connect one.
	#[op("phone no-host")]
	NoHost,
	/// Makes the window the phone client, as the iOS app is (bare: on), or
	/// not: at most 600 px wide, it takes the phone shell.
	///
	/// Last, so `phone no-host` is never read as a switch.
	#[op("phone [{on}]")]
	Phone(Option<OnOff>),
}

impl Script {
	/// Runs it and settles.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::NoHost => app.phone.hostless = true,
			Self::Phone(on) => app.phone.client = on.is_none_or(OnOff::on),
		}
		app.render();
		Ok(Settle::After(450.0))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A drag at rest at `at` (how far out), from the pointer at 0 at time 0.
	fn drag(at: f32) -> Drag {
		let mut drag =
			Drag { from: 0.0, x0: 0.0, width: 300.0, at, recent: [(0.0, 0.0); RECENT], len: 0 };
		drag.sample(0.0, 0.0);
		drag
	}

	#[test]
	fn a_flick_wins_over_how_far_the_drawer_is_out() {
		let settles = |at: f32, speed: f32| {
			let mut drag = drag(at);
			drag.sample(speed * 10.0, 10.0);
			drag.settles_open()
		};
		assert!(settles(0.2, FLING * 2.0), "a quick pull opens it from barely out");
		assert!(!settles(0.9, -FLING * 2.0), "a quick push closes it from nearly out");
		assert!(settles(0.5, 0.1), "a slow drag half out stays out");
		assert!(!settles(0.45, FLING * 0.9), "short of a flick, where it is decides");
	}

	/// A pull from the edge that slows in its last moves before the finger
	/// lifts flings by how fast it went over the last 100 ms; a finger that
	/// rested longer than that lifts without a flick.
	#[test]
	fn a_pull_slowing_as_it_lifts_still_flings() {
		let mut pull = drag(0.0);
		let (mut x, mut t) = (0.0, 0.0);
		for step in [7.0; 10].into_iter().chain([1.0; 4]) {
			x += step;
			t += 8.0;
			pull.sample(x, t);
		}
		pull.at = x / 320.0;
		assert!(pull.settles_open(), "74 px in 112 ms, the last 32 ms slow, open it");
		pull.sample(x, t + 150.0);
		assert!(!pull.settles_open(), "resting before the lift, where it is decides");
	}
}
