//! The phone shell: Tern on an iPhone.
//!
//! The iOS client ([`CLIENT`], the web client in a phone's or tablet's
//! browser, or any window a scenario's `phone on` makes one) under
//! [`COMPACT`] px wide trades its layout's chrome for a phone's
//! (`html.tn-phone`, `styles/phone.css`; no `lay-*` class applies meanwhile
//! and [`super::shell::layout`] is `None`):
//!
//! - **The top bar** (`#tn-ph-top`): the menu button, wearing the active tab's
//!   Deck icon, which opens the drawer — or, in a child page of the focused
//!   pane (a git diff over its list, a subagent over its parent), Back named
//!   for the level above, a hold listing every level and the drawer (the one
//!   back rule, [`super::phone_nav`]); two lines that stay: the active tab's
//!   title (with `1/3` in a split tab: which pane shows) over where its focused
//!   pane is (its directory, or the command it runs beside a live dot), or what
//!   the focused pane's own page says ([`page_title`]), a press on them raising
//!   the switcher ([`super::phone_switch`]); a page's own buttons
//!   ([`page_tools`]); the bell (the inbox badge, moved here from `#tabbar`), ⋯
//!   (the pane and tab sheet, [`super::phone_actions`]) and New
//!   ([`super::phone_new`]; held, Carly, as the bell held). It is the status
//!   line's home: pane headers leave the directory to it. The software keyboard
//!   up (the window short of 520 px), it slims to the title.
//! - **No bar at the bottom**: `#tabbar` hides, and the panes run to the
//!   window's foot, where a chat's composer sits.
//! - **The drawer** (`#tn-drawer`), the sidebar, lying under the window
//!   (`#tn-ph-win`: the top bar, the panes and a scrim, one card), which slides
//!   aside by the drawer's width to show it, shrinking a little ([`SHRINK`])
//!   and rounding its corners ([`ROUND`]) as it goes (X's navigation), while
//!   the drawer comes from a little behind ([`DEPTH`]) and the scrim dims the
//!   card. It is Home, under one header line: the host card (the account's
//!   picture or the host's initial, the host with a chevron, `@user` there and
//!   the connection; a press opens Hosts, [`super::phone_hosts`]), then the
//!   search ([`super::phone_search`], which takes the line over as a field) and
//!   the cards toggle. Under it, the tabs that need you ([`mark`]: a failure, a
//!   question, a bell, a finish) lead the list, tinted, out of their sessions
//!   until seen; then the host's sessions, each heading its tabs (a press on
//!   its name folds it, `⋯` its actions, `+` a tab there): each tab its Deck
//!   icon, title, what it runs or its directory and a status chip when
//!   something in it needs you ([`mark`]), else, while it runs, how long (its
//!   clock, [`Start`]: `14s`, `4m`, `1h 3m`, moving on only while the drawer is
//!   open), a split tab's other panes under it on a tree guide (its row stands
//!   for the focused one, [`panes_of`]). A press on a tab shows it, on a pane
//!   focuses it; a swipe left on either offers Park and Close
//!   ([`super::phone_swipe`]), a long press on a tab its menu. As cards, each
//!   tab shows its last picture instead ([`super::thumbs`]). Then New session,
//!   Parked for later (while any are), Carly, Files and Settings, the list
//!   running to the screen's foot. The Deck opens it; the scrim, Esc or
//!   choosing a row closes it. At the focused pane's root a finger pulls it in
//!   from the left edge (`#tn-ph-edge`; in a child page that edge pops the page
//!   instead) and pushes it back out (a sideways drag on it or the scrim),
//!   following 1:1; let go, it settles by how far it is out and how fast it
//!   moved ([`FLING`]); cancellation keeps its prior open state. On Android,
//!   the system owns its reserved Back edges: completing Back, after the
//!   keyboard and other transients dismiss, closes the open drawer, else goes
//!   up a level of a child page, else opens the drawer.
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
#[cfg(native)]
use stencil_harness::{CommandError, Settle};
use stencil_i18n::tr;
use stencil_kit::{
	DotState, StatusDot,
	motion::{
		Frame, SAMPLE_HZ,
		fling::{self, SpringParams},
		timing,
	},
};
use stencil_math::DVec2;
use stencil_tern_icons::Icon;
use stencil_ui::{
	Component, Event, ImageKey, Key, NodeId, PointerButton, Retention,
	anim::{AnimId, Fill},
	css::{Property as P, TimingFunction, TransformFn},
	ui,
};
use stencil_window::grammar::{Grammar, OnOff};

use super::{
	Tern, account,
	commands::Command,
	deck::{self, Card, Deck},
	edge_panel::Drag,
	guard::{self, Target},
	hosts, inbox, menus, palette, place, prefs, stage,
	tabbar::{self, TabRow},
	touch::{self, Haptic},
};
use crate::session::{Pane, hosts::HostState, place::Place};

/// Whether this build is the phone client: its compact windows take the
/// shell.
const CLIENT: bool = cfg!(not(hosts));
/// Whether this build runs no programs of its own
/// ([`crate::limits::this_room`]): its sessions wait for a host.
const HOSTLESS: bool = cfg!(not(hosts));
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
/// How fast a released drag must move to settle the way it went, however far
/// out the drawer is (px/ms).
const FLING: f32 = 0.35;
/// How far a press on the open drawer or the scrim travels sideways before
/// it drags the drawer (px).
const SLOP: f32 = 10.0;
/// How long the drawer takes to slide (ms; the transitions in `phone.css`):
/// a closed one hides from assistive tech once it is out of sight.
const SLIDE_MS: f64 = 420.0;
/// A released drawer's spring: smooth (no overshoot), `UIKit`'s .5 s
/// response ([`settle`]).
const SETTLE_RESPONSE: f64 = 0.5;
/// The damping ratio of a hard fling open: a little bounce (.3).
const FLING_ZETA: f64 = 0.7;
/// Faster than this (drawer widths per second) a fling open is hard.
const HARD_FLING: f64 = 4.0;

/// The phone shell: whether it shows, its mounted parts and the drawer's
/// state (a field of the app).
#[derive(Default)]
pub struct Phone {
	/// The shell shows (`html.tn-phone`).
	on:                bool,
	/// A scenario (`phone on`), or a touch-first device under the web client,
	/// made this window the phone client.
	client:            bool,
	/// A scenario made it run no programs of its own (`phone no-host`).
	hostless:          bool,
	/// `.tn-hello`, the welcome over a session no host runs.
	hello:             NodeId,
	/// Whether it shows.
	greets:            bool,
	/// Its parts that say a host is on its way.
	wait:              Wait,
	/// The host it says is on its way (named), in place of how to connect
	/// one, and whether it failed to come back.
	waits:             Option<(String, bool)>,
	/// The drawer is open.
	open:              bool,
	/// Bumped as the drawer opens or closes, so a late hide leaves a newer
	/// state alone.
	seq:               u32,
	/// What had focus before the drawer opened (it gets it back).
	prev:              Option<NodeId>,
	/// A drag moving the drawer.
	drag:              Option<Drag>,
	/// The springs a released drag settles the drawer, scrim and card on
	/// ([`settle`]).
	settling:          Vec<AnimId>,
	/// How long the settling springs run (ms), so a closing drawer hides
	/// only once it landed.
	settle_ms:         f64,
	/// A press on the open drawer or the scrim that may become a drag.
	press:             Option<stencil_math::Vec2>,
	/// `#tn-ph-win`: the window as one card over the drawer (the top bar,
	/// `#panel` while the shell shows, the scrim).
	win:               NodeId,
	/// The top bar's parts.
	bar:               Bar,
	/// The drawer's parts.
	drawer:            Drawer,
	/// What the top bar last showed.
	topped:            Option<Top>,
	/// What the drawer last showed.
	listed:            Option<Sheet>,
	/// The drawer's running clocks: each row's elapsed time and when its
	/// work started ([`tick_clocks`]).
	clocks:            Vec<(NodeId, Start)>,
	/// The timer that moves them on, while the drawer is open.
	tick:              Option<stencil_ui::TimerId>,
	/// The drawer shows its tabs as cards ([`toggle_cards`]).
	cards:             bool,
	/// The drawer's search ([`super::phone_search`]).
	pub(super) search: super::phone_search::Search,
	/// The Hosts page ([`super::phone_hosts`]).
	pub(super) hosts:  super::phone_hosts::Page,
	/// The Watch card ([`super::phone_watch`]).
	pub(super) watch:  super::phone_watch::Watch,
	/// The New sheet's choices ([`super::phone_new`]).
	pub(super) new:    super::phone_new::New,
	/// The row a finger swipes aside ([`super::phone_swipe`]).
	pub(super) swipes: super::phone_swipe::Swipes,
	/// The one back rule's edge pop ([`super::phone_nav`]).
	pub(super) nav:    super::phone_nav::Nav,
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
	/// `#tn-ph-top`.
	top:   NodeId,
	/// The menu button.
	menu:  NodeId,
	/// Where the menu button wears the active tab's Deck icon.
	dk:    NodeId,
	/// Back, in the menu button's place in a child page.
	back:  NodeId,
	/// What it goes back to.
	to:    NodeId,
	/// The title button (`.ph-head`).
	head:  NodeId,
	/// The tab's title.
	name:  NodeId,
	/// Which of a split tab's panes shows (`1/3`).
	count: NodeId,
	/// The line under the title (`.ph-sub`).
	sub:   NodeId,
	/// The command running, beside its live dot (`[hidden]` while none).
	run:   NodeId,
	/// The command's words.
	say:   NodeId,
	/// The directory.
	place: NodeId,
	/// A pane's own page's buttons ([`page_tools`]).
	page:  NodeId,
	/// The buttons at the bar's end: the bell, ⋯, New.
	tools: NodeId,
	/// Pane and tab actions, ⋯ (the bell goes before it).
	more:  NodeId,
}

/// The drawer's mounted parts.
#[derive(Clone, Copy, Default)]
pub(super) struct Drawer {
	/// `#tn-drawer`.
	root:               NodeId,
	/// `#tn-ph-scrim`, over the rest of the window.
	scrim:              NodeId,
	/// `#tn-ph-edge`, the strip a finger pulls the drawer in from.
	edge:               NodeId,
	/// The host card, which opens Hosts.
	card:               NodeId,
	/// The avatar.
	av:                 NodeId,
	/// The host's name.
	host:               NodeId,
	/// `@user` and the connection.
	handle:             NodeId,
	/// Where Retry shows for a stalled host.
	retry:              NodeId,
	/// The header line (`.dw-me`), which the search's field takes over
	/// (`.searching`).
	pub(super) find:    NodeId,
	/// The cards toggle.
	look:               NodeId,
	/// The list the search's results replace (`.dw-nav`).
	pub(super) nav:     NodeId,
	/// The tabs that need you, then the sessions, each heading its tabs.
	spaces:             NodeId,
	/// The Parked row (`[hidden]` while none are).
	parked:             NodeId,
	/// Its count.
	pcount:             NodeId,
	/// The Files row's line: where Files opens.
	fmeta:              NodeId,
	/// The search's results (`.dw-results`).
	pub(super) results: NodeId,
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
	/// The levels above where the focused pane is ([`super::phone_nav`]).
	above: Vec<super::phone_nav::Crumb>,
	/// Which of a split tab's panes shows, of how many.
	of:    Option<(usize, usize)>,
	/// The focused pane's own page's title ([`page_title`]).
	page:  Option<PageTitle>,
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
	link:   Option<(std::borrow::Cow<'static, str>, &'static str, String)>,
	/// Whether it offers Retry: a remote host whose link is stalled,
	/// reconnecting or failed.
	retry:  bool,
	/// The tabs that need you ([`Mark::needs`]), the current session's first,
	/// out of their sessions.
	top:    Vec<TabItem>,
	/// The host's sessions, the current one first.
	spaces: Vec<Space>,
	/// The current session's parked panes.
	parked: usize,
	/// Where Files opens (its row's line).
	files:  Option<String>,
	/// Its tabs show as cards.
	cards:  bool,
}

/// A session in the drawer: its head and its tabs.
#[derive(Clone, Debug, PartialEq)]
struct Space {
	/// Its id.
	id:     u64,
	/// Its name.
	name:   String,
	/// It is the current one.
	on:     bool,
	/// It is locked (closing its tabs asks first).
	locked: bool,
	/// Its tabs are folded away.
	folded: bool,
	/// Its tabs as the tab lists show them.
	tabs:   Vec<TabItem>,
}

/// A tab in the drawer.
#[derive(Clone, Debug, PartialEq)]
struct TabItem {
	/// As the tab lists show it.
	row:   TabRow,
	/// Its second line: the command its focused pane runs while busy, else
	/// that pane's directory (empty when the title says it), after its
	/// session's name when it leads the list out of another session.
	sub:   String,
	/// `sub` is a running command.
	runs:  bool,
	/// What needs you in it, else that it runs, over all its panes
	/// ([`mark`]): its card's chip, and whether it leads the list.
	mark:  Option<Mark>,
	/// Its row's chip: what needs you ([`mark`]) in the panes the row stands
	/// for (the one pane, or a split tab's focused one; none for a named
	/// split tab, whose panes each carry theirs).
	chip:  Option<Mark>,
	/// Without a chip, when that pane's work started: its row's clock.
	clock: Option<Start>,
	/// Its panes but the one its row names ([`panes_of`]), when it is split.
	panes: Vec<PaneItem>,
	/// A thumbnail of it is at hand (cards, [`super::thumbs`]).
	shot:  bool,
}

/// A tab's status chip: its words and tone (`phone.css`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Mark {
	/// Its words (`exit 2`, `waiting`, `running`).
	words: String,
	/// Its tone: `bad`, `warn`, `pen`, `ok` or `live`.
	tone:  &'static str,
	/// It is an inbox entry (anything but running): the tab leads the
	/// drawer's list until it is seen.
	needs: bool,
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
	/// Its status ([`mark`]): its row's chip when it needs you, else only
	/// its row's spoken label.
	mark:  Option<Mark>,
	/// Without a chip, when its work started: its row's clock.
	clock: Option<Start>,
}

/// When a pane's work started, which a running row's clock counts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Start {
	/// Its program said it works ([`crate::session::PaneSignals::since`],
	/// on [`stencil_time::clock::now`]): an agent's turn.
	Said(jiff::Timestamp),
	/// Its shell's command started (OSC 133;C, on
	/// [`stencil_time::clock::instant`]).
	Ran(web_time::Instant),
}

impl Start {
	/// When busy pane `p`'s work started: its program's turn while it says
	/// it works, else its command's; `None` while it is idle.
	fn of(p: &Pane) -> Option<Self> {
		if !p.busy() {
			return None;
		}
		p.signals
			.since
			.filter(|_| p.working())
			.map(Self::Said)
			.or_else(|| p.commands.running.as_ref().map(|r| Self::Ran(r.started)))
	}

	/// How long it has run, on the clock it started on.
	fn elapsed(self) -> std::time::Duration {
		match self {
			Self::Said(at) => {
				std::time::Duration::try_from(stencil_time::clock::now().duration_since(at))
					.unwrap_or_default()
			},
			Self::Ran(at) => stencil_time::clock::since(at),
		}
	}
}

/// A row's clock: `14s` under a minute, `4m` under an hour, then `1h 3m`.
fn clock_text(d: std::time::Duration) -> String {
	let s = d.as_secs();
	match s {
		0..60 => format!("{s}s"),
		60..3_600 => format!("{}m", s / 60),
		_ if s / 60 % 60 == 0 => format!("{}h", s / 3_600),
		_ => format!("{}h {}m", s / 3_600, s / 60 % 60),
	}
}

/// How long until clock text of `d` changes (ms): the next second under a
/// minute, else the next minute.
fn clock_next(d: std::time::Duration) -> f64 {
	let ms = d.as_secs_f64() * 1_000.0;
	let unit = if ms < 60_000.0 { 1_000.0 } else { 60_000.0 };
	unit - ms % unit
}

/// Mounts the window card (its top bar and scrim; `#panel` joins it while
/// the shell shows), the drawer and the edge strip into `<body>`, hidden
/// until the shell shows.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let win = ui!(ui, body => <div id="tn-ph-win"/>).root;
	// The card's fill is drawn over the drawer: as the body's own paint it
	// would follow the drawer's canvas there, and the body would composite
	// the drawer, the top bar and every pane again in each frame one of them
	// changes. As the card's own canvas it lies under the card's fragments,
	// and the present pass draws them all itself.
	ui.set_retention(win, Retention::FRAGMENT);
	let t = ui!(ui, win =>
		<header id="tn-ph-top" aria-label={tr!("phone.shell.tab")}>
			<button ref=menu class="icon-btn ph-menu tp-press tp-btn" aria-label={tr!("phone.shell.menu")} title={tr!("phone.shell.menu")}
				aria-haspopup="dialog" aria-expanded="false"
				on:click={|app: &mut Tern, _| toggle(app)}>
				<span ref=dk class="ph-dk"/><i:align-left/>
			</button>
			<button ref=back class="ph-back" hidden
				on:click={|app: &mut Tern, _| {
					super::phone_nav::back(app);
				}}
				on:pointerdown={super::phone_nav::back_press}>
				<i:back/><span ref=to class="ph-to"/>
			</button>
			<button ref=head class="ph-head tp-press" aria-haspopup="dialog" on:click={head_press}
				on:pointerdown={super::phone_peek::title_hold}>
				<span class="ph-t">
					<span ref=name class="ph-nm"/><span ref=count class="ph-count" hidden/><i:chev/>
				</span>
				<span ref=sub class="ph-sub">
					<span ref=run class="ph-run" hidden><span ref=say class="ph-say"/></span>
					<span ref=place class="ph-place"/>
				</span>
			</button>
			<span class="ph-sp"/>
			<span ref=page class="ph-page-tools"/>
			<span ref=tools class="ph-tools">
				<button ref=more class="icon-btn ph-more tp-press tp-btn" aria-label={tr!("phone.shell.pane_and_tab_actions")}
					title={tr!("phone.shell.pane_and_tab_actions")} aria-haspopup="dialog"
					on:click={|app: &mut Tern, _| super::phone_actions::open(app)}><i:more/></button>
				<button class="icon-btn ph-add tp-press tp-btn" aria-label={tr!("phone.shell.new")}
					title={tr!("phone.shell.new_tab_or_block_hold_to_ask_carly")} aria-haspopup="dialog"
					on:click={|app: &mut Tern, _| super::phone_new::open(app)}
					on:pointerdown={add_hold}><i:plus/></button>
			</span>
		</header>
	);
	// Scrolling a pane must not rasterize the phone's unchanged vector
	// chrome again. Its own updates still damage this small retained canvas.
	ui.set_retention(t.root, Retention::FRAGMENT);
	let dot = StatusDot::new(DotState::Live)
		.title(&tr!("phone.shell.running"))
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
		<aside id="tn-drawer" role="dialog" aria-modal="false" aria-label={tr!("phone.shell.menu")} tabindex="-1"
			aria-hidden="true" hidden on:keydown={drawer_key}
			on:pointerdown={press} on:pointermove={press_move} on:pointerup={release}
			on:pointercancel={cancel}>
			<header ref=find class="dw-me">
				<button ref=card class="dw-card tp-press" aria-haspopup="dialog"
					on:click={|app: &mut Tern, _| super::phone_hosts::open(app)}>
					<span ref=av class="dw-av" aria-hidden="true"/>
					<span class="dw-id">
						<span class="dw-hn">
							<span ref=host class="dw-host"/>
							<i:chev/>
						</span>
						<span ref=handle class="dw-handle"/>
					</span>
				</button>
				<span ref=retry class="dw-retry-at"/>
				<button class="icon-btn dw-search tp-press tp-btn"
					aria-label={tr!("phone.shell.jump_to_tab_file_action")} title={tr!("phone.shell.jump_to_tab_file_action")}
					on:click={|app: &mut Tern, _| super::phone_search::open(app)}><i:search/></button>
				<button ref=look class="icon-btn dw-look tp-press tp-btn" aria-pressed="false"
					aria-label={tr!("phone.shell.show_tabs_as_cards")} title={tr!("phone.shell.show_tabs_as_cards")}
					on:click={|app: &mut Tern, _| toggle_cards(app)}><i:grid/></button>
			</header>
			<nav ref=nav class="dw-nav" aria-label={tr!("phone.shell.menu")}>
				<div ref=spaces class="dw-spaces"/>
				<button class="dw-row dw-new tp-press" on:click={|app: &mut Tern, _| run(app, Command::NewSession)}>
					<i:stack/><span class="lbl">{tr!("phone.shell.new_session")}</span>
				</button>
				<div class="dw-sep"/>
				<button ref=parked class="dw-row tp-press" aria-haspopup="dialog"
					on:click={|app: &mut Tern, _| {
						close(app);
						super::phone_switch::open_parked(app);
					}}>
					<i:cards/><span class="lbl">{tr!("phone.shell.parked_for_later")}</span><span ref=pcount class="meta"/>
				</button>
				<button class="dw-row tp-press" on:click={|app: &mut Tern, _| run(app, Command::Carly)}>
					<i:sparkle/><span class="lbl">{tr!("phone.shell.carly")}</span>
				</button>
				<button class="dw-row dw-files tp-press" on:click={|app: &mut Tern, _| run(app, Command::Files)}>
					<i:files/><span class="dw-tx"><span class="lbl">{tr!("phone.shell.files")}</span><span ref=fmeta class="dw-sub"/></span>
				</button>
				<button class="dw-row tp-press" on:click={|app: &mut Tern, _| {
					close(app);
					prefs::open(app, None);
				}}>
					<i:gear/><span class="lbl">{tr!("phone.shell.settings")}</span>
				</button>
			</nav>
			<div ref=results class="dw-results" hidden/>
		</aside>
	);
	// The drawer translates as one surface; its text and vector icons only
	// need rasterizing when the account, sessions or selection change.
	ui.set_retention(d.root, Retention::FRAGMENT);
	stencil_kit::focus::contain(ui, d.root);
	// The strip a finger pulls the drawer in from.
	let edge = ui!(ui, body =>
		<div id="tn-ph-edge" aria-hidden="true" on:pointerdown={edge_down}
			on:pointermove={edge_move} on:pointerup={edge_up} on:pointercancel={edge_cancel}/>
	);
	let panel = app.regions.panel;
	let step = if stencil_platform::camera::SUPPORTED {
		tr!("phone.shell.scan_the_code_it_shows_that_s_it")
	} else {
		tr!("phone.shell.point_this_device_s_camera_at_the_code")
	};
	let hello = ui!(ui, panel =>
		<section class="tn-hello" aria-labelledby="tn-hello-t" hidden>
			<nav class="hl-nav" aria-label={tr!("phone.shell.connect")}>
				<button class="hl-hosts tp-press tp-btn" aria-label={tr!("phone.shell.hosts")} title={tr!("phone.shell.hosts")}
					on:click={|app: &mut Tern, _| {
						// A tablet's wide window has no Hosts page: the
						// palette's host switcher lists them instead.
						if on(app) {
							super::phone_hosts::open(app);
						} else {
							Command::SwitchHost.run(app);
						}
					}}>
					<i:back/>{tr!("phone.shell.hosts")}
				</button>
				<button class="icon-btn hl-gear tp-press tp-btn" aria-label={tr!("phone.shell.settings")} title={tr!("phone.shell.settings")}
					on:click={|app: &mut Tern, _| prefs::open(app, None)}><i:gear/></button>
			</nav>
			<div ref=card class="hl-card">
				<span class="hl-ring" aria-hidden="true"><span class="hl-mark"><i:tern/></span></span>
				<h1 id="tn-hello-t" class="hl-t">{tr!("phone.shell.connect_your_computer")}</h1>
				<p class="hl-lead">{tr!("phone.shell.tern_here_runs_the_sessions_on_your_computer")}</p>
				<ol class="hl-steps">
					<li><span class="hl-n">"1"</span><span class="hl-step">{tr!("phone.shell.on_your_computer_open_tern_and_choose")}<b>{tr!("phone.shell.connect_from_mobile")}</b>{tr!("phone.shell.in_the_command_palette")}</span></li>
					<li><span class="hl-n">"2"</span><span class="hl-step">{step}</span></li>
				</ol>
				<div class="hl-acts">
					<button ref=scan class="btn accent hl-add hl-scan tp-press tp-btn" on:click={|app: &mut Tern, _| {
						#[cfg(native)]
						super::scan::open(app);
						#[cfg(wasm)]
						let _ = app;
					}}>
						<i:scan-qr/>{tr!("phone.shell.scan_the_code")}
					</button>
					<button class="btn hl-add hl-addr tp-press tp-btn" on:click={|app: &mut Tern, _| Command::AddRemoteHost.run(app)}>
						<i:server/>{tr!("phone.shell.add_a_host_by_address")}
					</button>
				</div>
			</div>
		</section>
	);
	ui.set_attr(hello.scan, "hidden", !stencil_platform::camera::SUPPORTED);
	let (wait, wait_t) = super::link::mount_cold(app, hello.root, hello.card);
	app.phone_ui.bar.wait = Wait { card: wait, title: wait_t, steps: hello.card };
	let hello = hello.root;
	app.phone_ui.bar.hello = hello;
	app.phone_ui.bar.win = win;
	super::phone_nav::mount(app, win, t.root);
	app.phone_ui.bar.bar = Bar {
		top:   t.root,
		menu:  t.menu,
		dk:    t.dk,
		back:  t.back,
		to:    t.to,
		head:  t.head,
		name:  t.name,
		count: t.count,
		sub:   t.sub,
		run:   t.run,
		say:   t.say,
		place: t.place,
		page:  t.page,
		tools: t.tools,
		more:  t.more,
	};
	app.phone_ui.bar.drawer = Drawer {
		root: d.root,
		scrim,
		edge: edge.root,
		card: d.card,
		av: d.av,
		host: d.host,
		handle: d.handle,
		retry: d.retry,
		find: d.find,
		look: d.look,
		nav: d.nav,
		spaces: d.spaces,
		parked: d.parked,
		pcount: d.pcount,
		fmeta: d.fmeta,
		results: d.results,
	};
	super::phone_hosts::mount(app);
	super::phone_watch::mount(app);
}

/// `#tn-ph-top`, the top bar: views of a pane's own pages put their state
/// on it as classes.
pub const fn top_bar(app: &Tern) -> NodeId {
	app.phone_ui.bar.bar.top
}

/// The line under the top bar's title (`.ph-sub`): where the pane is, or
/// what a pane's own page says ([`PageTitle::sub`]).
pub const fn title_sub(app: &Tern) -> NodeId {
	app.phone_ui.bar.bar.sub
}

/// Where the top bar's leading button wears the active tab's Deck icon
/// (`.ph-dk`).
pub const fn deck_icon(app: &Tern) -> NodeId {
	app.phone_ui.bar.bar.dk
}

/// `.ph-page-tools`, before the bell, ⋯ and New: a pane's own page puts
/// its buttons here (an editor's Undo and Done) and hides `.ph-tools`
/// with a class on [`top_bar`] while they show.
pub const fn page_tools(app: &Tern) -> NodeId {
	app.phone_ui.bar.bar.page
}

/// Whether the welcome (connect a host) covers the panes.
pub const fn greets(app: &Tern) -> bool {
	app.phone_ui.bar.greets
}

/// Whether the phone shell shows.
pub const fn on(app: &Tern) -> bool {
	app.phone_ui.bar.on
}

/// Whether the window is the touch-first phone client (the iOS app, the web
/// client in a phone's or tablet's browser, or a window a scenario's
/// `phone on` made one), at any width.
pub const fn client(app: &Tern) -> bool {
	CLIENT || app.phone_ui.bar.client
}

/// Makes the web client the phone client when its browser runs on a
/// touch-first device (`touch_first`); a desktop browser keeps the desktop's
/// layout and rules.
#[cfg(wasm)]
pub const fn touch_first(app: &mut Tern, touch_first: bool) {
	app.phone_ui.bar.client = touch_first;
}

/// Whether the window should show the shell: a phone client's, at most
/// [`COMPACT`] px wide.
fn wanted(app: &Tern) -> bool {
	let width = app.ui.viewport.w;
	!app.is_embed() && (CLIENT || app.phone_ui.bar.client) && width > 0.0 && width <= COMPACT
}

/// Turns the shell on or off as the window's width and the client call for it.
///
/// `html.tn-phone`, the bell into the top bar and the settings sheet over the
/// whole window, or back. Runs before the views sync (they read [`on`]).
pub fn apply(app: &mut Tern) {
	let on = wanted(app);
	if on == app.phone_ui.bar.on {
		return;
	}
	tracing::debug!(on, "phone shell");
	if !on {
		end_drag(app);
		super::phone_nav::cancel(app);
		set_open(app, false);
	}
	app.phone_ui.bar.on = on;
	app.phone_ui.bar.topped = None;
	app.phone_ui.bar.listed = None;
	let html = app.ui.root();
	app.ui.toggle_class(html, "tn-phone", on);
	// The panes join the window card, under its top bar, or go back to their
	// place in `<body>` (before the ambient band).
	let panel = app.regions.panel;
	if on {
		let win = app.phone_ui.bar.win;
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
			let Bar { tools, more, .. } = app.phone_ui.bar.bar;
			app.ui.insert_before(tools, bell, Some(more));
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
	let greets = !app.is_embed()
		&& (HOSTLESS || app.phone_ui.bar.hostless)
		&& app.session.current_host() == crate::session::hosts::LOCAL;
	if greets != app.phone_ui.bar.greets {
		app.phone_ui.bar.greets = greets;
		let hello = app.phone_ui.bar.hello;
		app.ui.set_attr(hello, "hidden", !greets);
		// No session chrome over the welcome: no top bar, no drawer edge.
		let (win, edge) = (app.phone_ui.bar.win, app.phone_ui.bar.drawer.edge);
		app.ui.toggle_class(win, "ph-hello", greets);
		app.ui.toggle_class(edge, "ph-hello", greets);
	}
	let waits = super::link::cold_host(&app.session)
		.filter(|_| greets)
		.map(|h| {
			let failed = matches!(h.link.state, crate::session::hosts::HostState::Failed(_));
			(h.name.clone(), failed)
		});
	if waits == app.phone_ui.bar.waits {
		return;
	}
	let Wait { card, title, steps } = app.phone_ui.bar.wait;
	let ui = &mut app.ui;
	ui.set_attr(card, "hidden", waits.is_none());
	ui.set_attr(steps, "hidden", waits.is_some());
	ui.set_attr(
		app.phone_ui.bar.hello,
		"aria-labelledby",
		if waits.is_some() {
			"tn-hello-w"
		} else {
			"tn-hello-t"
		},
	);
	if let Some((name, failed)) = &waits {
		let said = if *failed {
			tr!("phone.shell.cannot_reach", name = name)
		} else {
			tr!("phone.shell.connecting_to", name = name)
		};
		ui.set_text(title, &said);
	}
	app.phone_ui.bar.waits = waits;
}

/// Re-renders once the window crossed [`COMPACT`] (each frame: a rotation,
/// a resize, Slide Over).
pub fn follow(app: &mut Tern) {
	if wanted(app) != app.phone_ui.bar.on {
		app.render();
	}
}

/// Syncs the top bar and, while it shows, the drawer (after the tab bar,
/// whose rows name the active tab); the drawer closes as the palette, the
/// settings or the inbox take the screen.
pub fn sync(app: &mut Tern) {
	sync_hello(app);
	super::phone_watch::sync(app);
	if !app.phone_ui.bar.on {
		return;
	}
	sync_top(app);
	super::file::phone::sync_bar(app, page_tools(app), top_bar(app));
	super::phone_hosts::sync(app);
	if app.phone_ui.bar.open && (palette::is_open(app) || prefs::is_open(app) || inbox::is_open(app))
	{
		app.phone_ui.bar.prev = None;
		set_open(app, false);
	}
	if app.phone_ui.bar.open || app.phone_ui.bar.drag.is_some() {
		sync_drawer(app);
		if app.phone_ui.bar.tick.is_none() {
			tick_clocks(app);
		}
		super::phone_search::sync(app);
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
				.and_then(|h| h.link.identity.as_ref())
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

/// A pane's own page's title for the top bar, over its tab's title and
/// where it is: a git diff's file, an open file and its save state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageTitle {
	/// The title.
	pub title: String,
	/// The line under it (always shown).
	pub sub:   String,
	/// The line's tone (`data-tone` on `.ph-sub`), if it has one.
	pub tone:  Option<&'static str>,
}

/// The title pane `pane` (the focused one) gives the top bar while it shows
/// a page of its own; `None` keeps the tab's. Each kind with such pages
/// answers here.
fn page_title(app: &Tern, pane: u64) -> Option<PageTitle> {
	if let Some((title, sub, tone)) = super::file::phone::phone_top(app, pane) {
		return Some(PageTitle { title, sub, tone });
	}
	if let Some((title, sub)) = super::git::phone_title(app, pane) {
		return Some(PageTitle { title, sub, tone: None });
	}
	None
}

/// A press on the top bar's title while pane `pane` (the focused one) shows
/// a page of its own: true when that page took it (its own sheet), so the
/// switcher stays shut. Each kind with such pages answers here.
fn page_press(app: &mut Tern, pane: u64) -> bool {
	super::file::phone::phone_title(app, pane) || super::git::phone_title_press(app, pane)
}

/// Shows the active tab and where its focused pane is (or what the focused
/// pane's own page says, [`page_title`]); a split tab's title says which of
/// its panes shows (`1/3`).
fn sync_top(app: &mut Tern) {
	super::phone_agent::title(app);
	let s = &app.session;
	let status = super::widgets::status(s);
	let tab = s.tab();
	let page = tab.and_then(|t| page_title(app, t.focus));
	let top = Top {
		tab: tab.map(|t| t.id),
		deck: tab.map_or_default(|t| Deck::of(s, t)),
		title: tabbar::active_title(app).unwrap_or_else(|| s.current_space().name.clone()),
		place: status.place,
		run: status.running.filter(|_| status.busy),
		above: super::phone_nav::here(app),
		of: tab.and_then(|t| {
			let leaves = t.root.leaves();
			let at = leaves.iter().position(|&l| l == t.focus)?;
			(leaves.len() > 1).then_some((at + 1, leaves.len()))
		}),
		page,
	};
	let was = app.phone_ui.bar.topped.take();
	if was.as_ref() == Some(&top) {
		app.phone_ui.bar.topped = was;
		return;
	}
	let b = app.phone_ui.bar.bar;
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
	if was.as_ref().is_none_or(|w| w.above != top.above) {
		lead(app, &top.above, was.as_ref().map(|w| w.above.as_slice()));
	}
	let ui = &mut app.ui;
	let title = top
		.page
		.as_ref()
		.map_or(top.title.as_str(), |p| p.title.as_str());
	ui.set_text(b.name, title);
	ui.set_attr(b.count, "hidden", top.of.is_none() || top.page.is_some());
	let of = top.of.map(|(at, n)| format!("{at}/{n}"));
	if let Some(of) = &of {
		ui.set_text(b.count, of);
	}
	let what = match &of {
		Some(of) => tr!("phone.shell.pane_position", title = title, position = of),
		None => title.to_owned(),
	};
	ui.set_attr(b.head, "title", tr!("phone.shell.switch_pane_title", what = &what));
	ui.set_attr(b.head, "aria-label", tr!("phone.shell.switch_pane_aria", what = &what));
	match top.page.as_ref().and_then(|p| p.tone) {
		Some(tone) => ui.set_attr(b.sub, "data-tone", tone),
		None => ui.remove_attr(b.sub, "data-tone"),
	}
	if let Some(page) = &top.page {
		ui.set_attr(b.run, "hidden", true);
		ui.remove_attr(b.place, "hidden");
		ui.set_text(b.place, &page.sub);
		ui.set_attr(b.place, "title", page.sub.clone());
	} else if let Some(line) = &top.run {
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
	app.phone_ui.bar.topped = Some(top);
}

/// The top bar's leading button: the Deck at the focused pane's root, else
/// Back named for the level above (the last of `above`). After the first
/// paint (`was`, what it showed), the button whose label changed arrives.
fn lead(
	app: &mut Tern,
	above: &[super::phone_nav::Crumb],
	was: Option<&[super::phone_nav::Crumb]>,
) {
	let b = app.phone_ui.bar.bar;
	let parent = above.last();
	let ui = &mut app.ui;
	ui.set_attr(b.menu, "hidden", parent.is_some());
	ui.set_attr(b.back, "hidden", parent.is_none());
	if let Some(parent) = parent {
		ui.set_text(b.to, &parent.label);
		let label = tr!("phone.shell.back_to", label = &parent.label);
		ui.set_attr(b.back, "title", label.clone());
		ui.set_attr(b.back, "aria-label", label);
	}
	if was.is_some_and(|w| w.last() != parent) {
		let shown = if parent.is_some() { b.back } else { b.menu };
		ui.add_class(shown, "ph-in");
	}
}

/// A press on the title: the focused pane's own page takes it
/// ([`page_press`]), else the switcher rises (the tab's panes, the
/// session's other tabs, Parked for later).
fn head_press(app: &mut Tern, ev: &mut Event) {
	let Some(pane) = app.session.tab().map(|t| t.focus) else {
		return;
	};
	ev.stop();
	if !page_press(app, pane) {
		super::phone_switch::open(app);
	}
}

/// A long press on New (a secondary press, as a touch's long press is):
/// Carly, as a long press on the bell reaches her — the Attention sheet
/// with her field focused, a medium impact ([`super::attention::hold`]).
fn add_hold(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Secondary {
		return;
	}
	ev.prevent();
	ev.stop();
	super::attention::hold(app);
}

// ------------------------------------------------------------------ the drawer

/// What the drawer shows now.
fn sheet(app: &Tern) -> Sheet {
	let s = &app.session;
	let id = s.current_host();
	let host = s.host(id);
	let cards = app.phone_ui.bar.cards;
	let mut spaces: Vec<Space> = s
		.host_spaces(id)
		.into_iter()
		.map(|sp| Space {
			id:     sp.id,
			name:   sp.name.clone(),
			on:     sp.id == s.space,
			locked: sp.locked,
			folded: sp.folded,
			tabs:   tabbar::tab_rows(app, sp.id)
				.into_iter()
				.map(|row| {
					let tab = &s.tabs[row.index];
					let run = s
						.pane(tab.focus)
						.filter(|p| p.busy())
						.and_then(|p| p.commands.running.as_ref())
						.map(|r| r.line.clone())
						.filter(|l| !l.is_empty());
					let runs = run.is_some();
					let mut sub = run.unwrap_or_else(|| {
						s.pane(tab.focused_leaf())
							.map_or_default(|p| s.place(p).label)
					});
					// A tab named after what it runs or where it is says it once.
					if sub == row.title {
						sub.clear();
					}
					let leaves = tab.root.leaves();
					let all = mark(s, &leaves);
					let chip = match leaves.len() {
						1 => all.clone(),
						_ if row.named => None,
						_ => mark(s, &[tab.focused_leaf()]),
					}
					.filter(|m| m.needs);
					let lead = match leaves.len() {
						1 => leaves.first().copied(),
						_ if row.named => None,
						_ => Some(tab.focused_leaf()),
					};
					let clock = lead
						.filter(|_| chip.is_none())
						.and_then(|p| s.pane(p))
						.and_then(Start::of);
					TabItem {
						sub,
						runs,
						mark: all,
						chip,
						clock,
						panes: panes_of(s, tab, &row),
						shot: cards && app.thumbs.painter(tab.id).is_some(),
						row,
					}
				})
				.collect(),
		})
		.collect();
	// The current session first, the rest in switcher order.
	spaces.sort_by_key(|sp| !sp.on);
	let mut top = Vec::new();
	for sp in &mut spaces {
		for mut tab in sp
			.tabs
			.extract_if(.., |t| t.mark.as_ref().is_some_and(|m| m.needs))
		{
			if !sp.on {
				tab.sub = if tab.sub.is_empty() {
					sp.name.clone()
				} else {
					format!("{} · {}", sp.name, tab.sub)
				};
			}
			top.push(tab);
		}
	}
	Sheet {
		who: who(app),
		host: host.map_or_default(|h| h.name.clone()),
		user: host
			.and_then(|h| h.link.identity.as_ref())
			.map(|i| format!("@{}", i.acting().user)),
		link: host.filter(|h| !h.is_local()).map(|h| {
			let (words, tone) = link(&h.link.state);
			(words, tone, h.link.state.describe())
		}),
		retry: host.is_some_and(|h| !h.is_local() && h.link.state.retryable()),
		top,
		spaces,
		parked: s.park().len(),
		files: super::files::phone::drawer_meta(app),
		cards,
	}
}

/// The status chip of panes `leaves`: what needs you in them first (a
/// failure, then a question, a bell, a finish), else that one runs
/// something. Marks clear as their entries do, which viewing the pane does.
fn mark(s: &crate::session::Session, leaves: &[u64]) -> Option<Mark> {
	use crate::session::Alert;
	let rank = |a: &Alert| match a {
		Alert::Done(n) | Alert::Exited(n) if *n != 0 => 0,
		Alert::Failed => 0,
		Alert::Waiting => 1,
		Alert::Bell => 2,
		_ => 3,
	};
	let alert = leaves
		.iter()
		.filter_map(|&p| s.inbox.latest(p))
		.min_by_key(rank);
	let needs = |words: &str, tone| Some(Mark { words: words.to_owned(), tone, needs: true });
	match alert {
		Some(Alert::Done(n) | Alert::Exited(n)) if n != 0 => {
			needs(&tr!("phone.shell.exit_status", status = n), "bad")
		},
		Some(Alert::Failed) => needs(&tr!("phone.shell.mark_failed"), "bad"),
		Some(Alert::Waiting) => needs(&tr!("phone.shell.mark_waiting"), "pen"),
		Some(Alert::Bell) => needs(&tr!("phone.shell.mark_bell"), "warn"),
		Some(Alert::Done(_) | Alert::Exited(_) | Alert::Finished) => {
			needs(&tr!("phone.shell.mark_done"), "ok")
		},
		None if leaves.iter().any(|&p| s.pane(p).is_some_and(Pane::busy)) => Some(Mark {
			words: tr!("phone.shell.mark_running").into_owned(),
			tone:  "live",
			needs: false,
		}),
		None => None,
	}
}

/// Tab `tab`'s panes in reading order, when it is split (none otherwise),
/// but the focused one when `row` is titled after it: that row stands for it.
fn panes_of(s: &crate::session::Session, tab: &crate::session::Tab, row: &TabRow) -> Vec<PaneItem> {
	let leaves = tab.root.leaves();
	if leaves.len() < 2 {
		return Vec::new();
	}
	let lead = tab.focused_leaf();
	leaves
		.into_iter()
		.filter(|&id| row.named || id != lead)
		.filter_map(|id| s.pane(id))
		.map(|p| {
			let mark = mark(s, &[p.id]);
			PaneItem {
				id: p.id,
				label: p.label(),
				card: Card::of(s, p),
				on: p.id == tab.focus,
				clock: Start::of(p).filter(|_| mark.as_ref().is_none_or(|m| !m.needs)),
				mark,
			}
		})
		.collect()
}

/// Whether this window runs no programs of its own (the iOS app, or a
/// scenario's `phone no-host`): its sessions wait for a host.
pub(super) const fn hostless(app: &Tern) -> bool {
	HOSTLESS || app.phone_ui.bar.hostless
}

/// A remote host's connection in a word or two, and its tone (`phone.css`).
pub(super) fn link(state: &HostState) -> (std::borrow::Cow<'static, str>, &'static str) {
	match state {
		HostState::Connected => (tr!("phone.shell.connected"), "ok"),
		HostState::Connecting | HostState::Resuming => (tr!("phone.shell.connecting"), "wait"),
		HostState::Stalled | HostState::Reconnecting { .. } => {
			(tr!("phone.shell.reconnecting"), "wait")
		},
		HostState::Verify(_) => (tr!("phone.shell.verify_its_key"), "wait"),
		HostState::Failed(_) => (tr!("phone.shell.disconnected"), "bad"),
	}
}

/// Rebuilds the drawer when what it shows changed.
fn sync_drawer(app: &mut Tern) {
	let next = sheet(app);
	if app.phone_ui.bar.listed.as_ref() == Some(&next) {
		return;
	}
	if app
		.phone_ui
		.bar
		.listed
		.as_ref()
		.is_none_or(|was| was.who != next.who)
	{
		let av = app.phone_ui.bar.drawer.av;
		paint(app, av, &next.who);
	}
	let d = app.phone_ui.bar.drawer;
	let ui = &mut app.ui;
	ui.set_text(d.host, &next.host);
	ui.set_attr(d.card, "aria-label", tr!("phone.shell.host_card", host = &next.host));
	ui.set_attr(d.card, "title", tr!("phone.shell.hosts"));
	ui.clear_children(d.handle);
	if let Some(user) = &next.user {
		ui!(ui, d.handle => <span class="dw-user">{user.clone()}</span>);
	}
	if let Some((words, tone, detail)) = &next.link {
		ui!(ui, d.handle => <span class="dw-link" data-tone={*tone} title={detail.clone()}>{words.as_ref()}</span>);
	}
	ui.clear_children(d.retry);
	if next.retry {
		ui!(ui, d.retry =>
			<button class="dw-retry tp-press tp-btn" title={tr!("phone.shell.reconnect_to", host = &next.host)}
				on:click={|app: &mut Tern, _| {
					#[cfg(native)]
					app.session.retry_host(app.session.current_host());
					app.render();
				}}>{tr!("phone.shell.retry")}</button>
		);
	}
	ui.toggle_class(d.look, "on", next.cards);
	ui.set_attr(d.look, "aria-pressed", if next.cards { "true" } else { "false" });
	let look = if next.cards {
		tr!("phone.shell.show_tabs_as_a_list")
	} else {
		tr!("phone.shell.show_tabs_as_cards")
	};
	ui.set_attr(d.look, "aria-label", look.clone());
	ui.set_attr(d.look, "title", look);
	ui.toggle_class(d.spaces, "dw-cards", next.cards);
	ui.clear_children(d.spaces);
	let mut clocks = Vec::new();
	if !next.top.is_empty() {
		let top = ui!(ui, d.spaces =>
			<div class="dw-tabs dw-top" role="list" aria-label={tr!("phone.shell.needs_you")}/>
		)
		.root;
		for tab in &next.top {
			if next.cards {
				card(ui, top, tab);
			} else {
				tab_row(ui, top, tab, &mut clocks);
			}
		}
	}
	for space in &next.spaces {
		list_space(ui, d.spaces, space, next.cards, &mut clocks);
	}
	ui.set_attr(d.parked, "hidden", next.parked == 0);
	ui.set_text(d.pcount, next.parked.format_into(&mut std::fmt::NumBuffer::new()));
	ui.set_text(d.fmeta, next.files.as_deref().unwrap_or_default());
	app.phone_ui.bar.listed = Some(next);
	app.phone_ui.bar.clocks = clocks;
	tick_clocks(app);
	let d = app.phone_ui.bar.drawer;
	paint_cards(app, d.spaces);
}

/// Mounts session `space` into `host`: its head (a press on its name folds
/// it, `⋯` its actions, `+` a tab there), then its tabs as rows or `cards`,
/// adding the rows' running clocks to `clocks`.
fn list_space(
	ui: &mut stencil_ui::Ui<Tern>,
	host: NodeId,
	space: &Space,
	cards: bool,
	clocks: &mut Vec<(NodeId, Start)>,
) {
	let id = space.id;
	let count = space.tabs.len();
	let super::tabrow::Group::Phone { tabs, select, add } =
		super::tabrow::group(ui, host, super::tabrow::GroupLayout::Phone {
			name: &space.name,
			count,
			current: space.on,
		})
	else {
		unreachable!()
	};
	let name = space.name.clone();
	ui.toggle_class(select, "tp-press", true);
	ui.set_attr(select, "aria-expanded", if space.folded { "false" } else { "true" });
	ui.set_attr(
		select,
		"title",
		if space.folded {
			tr!("phone.shell.show_its_tabs")
		} else {
			tr!("phone.shell.fold_its_tabs")
		},
	);
	ui.on(select, stencil_ui::EventKind::Click, move |app: &mut Tern, _| fold(app, id));
	ui.add_class(add, "tp-press");
	ui.add_class(add, "tp-btn");
	ui.on(add, stencil_ui::EventKind::Click, move |app: &mut Tern, _| new_tab_in(app, id));
	if let Some(head) = ui.parent(add) {
		let more = ui!(ui, head =>
			<button class="icon-btn dw-smore tp-press tp-btn" aria-haspopup="dialog"
				aria-label={tr!("phone.shell.actions_for", name = &name)} title={tr!("phone.shell.actions_for", name = &name)}
				on:click={move |app: &mut Tern, _| super::phone_switch::session_actions(app, id)}>
				<i:more/>
			</button>
		)
		.root;
		ui.insert_before(head, more, Some(add));
	}
	if space.locked {
		ui!(ui, select => <span class="dw-lock" title={tr!("phone.shell.locked")} aria-label={tr!("phone.shell.locked_2")}><i:lock/></span>);
	}
	if let Some(section) = ui.parent(tabs) {
		ui.toggle_class(section, "folded", space.folded);
	}
	if space.folded {
		return;
	}
	if count == 0 {
		ui!(ui, tabs => <div class="dw-none">{tr!("phone.shell.no_tabs")}</div>);
	}
	for tab in &space.tabs {
		if cards {
			card(ui, tabs, tab);
		} else {
			tab_row(ui, tabs, tab, clocks);
		}
	}
}

/// Mounts tab `tab`'s row into `tabs`: its Deck icon, title, the command it
/// runs or its directory, its status chip, else how long it has run (its
/// clock, added to `clocks`); a swipe left offers Park and Close, a long
/// press its menu. A split tab's panes follow, indented, each with a Park
/// and Close of its own under a swipe left and its own chip or clock.
fn tab_row(
	ui: &mut stencil_ui::Ui<Tern>,
	tabs: NodeId,
	tab: &TabItem,
	clocks: &mut Vec<(NodeId, Start)>,
) {
	let row = &tab.row;
	let index = row.index;
	let tab_id = row.id;
	let sub = tab.sub.as_str();
	let wrap = super::phone_swipe::wrap(ui, tabs);
	let super::tabrow::Row::Phone { root, icon, title, sub: sub_node } =
		super::tabrow::mount(ui, wrap, super::tabrow::Layout::Phone)
	else {
		unreachable!()
	};
	ui.add_class(root, "tp-press");
	ui.toggle_class(root, "on", row.on);
	ui.set_attr(root, "aria-current", if row.on { "true" } else { "false" });
	ui.set_text(title, &row.title);
	ui.set_text(sub_node, sub);
	ui.toggle_class(sub_node, "run", tab.runs);
	if let Some(m) = &tab.chip {
		ui!(ui, root => <span class="dw-mark" data-tone={m.tone}>{m.words.clone()}</span>);
	}
	if let Some(start) = tab.clock {
		clock(ui, root, start, clocks);
	}
	if let Some(m) = &tab.mark {
		need(ui, root, m);
	}
	ui.on(root, stencil_ui::EventKind::Click, move |app: &mut Tern, _| {
		if !super::phone_swipe::swallow(app) {
			show_tab(app, index);
		}
	});
	ui.on(root, stencil_ui::EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary {
			tabbar::tab_press(app, index, ev);
		}
	});
	super::phone_swipe::actions(ui, wrap, root, vec![
		super::phone_swipe::Act::new(tr!("phone.shell.park"), "park", move |app| {
			park_tab(app, tab_id);
		}),
		super::phone_swipe::Act::new(tr!("phone.shell.close"), "close", move |app| {
			close_swiped(app, Target::Tab(tab_id));
		}),
	]);
	deck::mount(ui, icon, &row.deck, None);
	tabbar::color(ui, root, row.color);
	let mut label = if sub.is_empty() {
		row.title.clone()
	} else {
		tr!("phone.shell.tab_description", title = &row.title, sub = sub)
	};
	if let Some(m) = &tab.mark {
		label = tr!("phone.shell.tab_status", label = &label, status = &m.words);
	}
	ui.set_attr(root, "aria-label", label);
	let last = tab.panes.last().map(|p| p.id);
	for pane in &tab.panes {
		let id = pane.id;
		let wrap = super::phone_swipe::wrap(ui, tabs);
		let p = ui!(ui, wrap =>
			<button class="dw-pane tp-press" class:on={pane.on && row.on} class:last={last == Some(id)}
				role="listitem"
				aria-label={{
					let label = tr!("phone.shell.pane_of_tab", pane = &pane.label, tab = &row.title);
					match &pane.mark {
						Some(m) => tr!("phone.shell.tab_status", label = &label, status = &m.words),
						None => label,
					}
				}}
				on:click={move |app: &mut Tern, _| {
					if !super::phone_swipe::swallow(app) {
						show_pane(app, index, id);
					}
				}}>
				<span ref=dk class="dw-dk"/>
				<span class="dw-tt">{pane.label.clone()}</span>
			</button>
		);
		if let Some(m) = pane.mark.as_ref().filter(|m| m.needs) {
			ui!(ui, p.root => <span class="dw-mark" data-tone={m.tone}>{m.words.clone()}</span>);
		}
		if let Some(start) = pane.clock {
			clock(ui, p.root, start, clocks);
		}
		if let Some(m) = &tab.mark {
			need(ui, p.root, m);
		}
		deck::mount(ui, p.dk, &Deck { cards: vec![pane.card], ..Deck::default() }, None);
		super::phone_swipe::actions(ui, wrap, p.root, vec![
			super::phone_swipe::Act::new(tr!("phone.shell.park"), "park", move |app| {
				park_panes(app, &[id]);
			}),
			super::phone_swipe::Act::new(tr!("phone.shell.close"), "close", move |app| {
				close_swiped(app, Target::Pane(id));
			}),
		]);
	}
}

/// Mounts a running row's clock (`.dw-time`) into `row`: how long since
/// `start`, which [`tick_clocks`] moves on while the drawer is open. Its row's
/// label says that it runs; the clock is for the eye.
fn clock(
	ui: &mut stencil_ui::Ui<Tern>,
	row: NodeId,
	start: Start,
	clocks: &mut Vec<(NodeId, Start)>,
) {
	let node = ui!(ui, row =>
		<span class="dw-time" aria-hidden="true">{clock_text(start.elapsed())}</span>
	)
	.root;
	clocks.push((node, start));
}

/// Moves the drawer's clocks on and sets the timer for their next change,
/// while it is open (a drag counts); closed, they stand still.
fn tick_clocks(app: &mut Tern) {
	let bar = &mut app.phone_ui.bar;
	if let Some(timer) = bar.tick.take() {
		app.ui.cancel_timer(timer);
	}
	if !(bar.open || bar.drag.is_some()) || bar.clocks.is_empty() {
		return;
	}
	let mut next = f64::INFINITY;
	for &(node, start) in &bar.clocks {
		let ran = start.elapsed();
		app.ui.set_text(node, &clock_text(ran));
		next = next.min(clock_next(ran));
	}
	bar.tick = Some(app.ui.after(next, tick_clocks));
}

/// Tints a tab's row or card by what needs you in it (`.need`), when `m`
/// does: it leads the list.
fn need(ui: &mut stencil_ui::Ui<Tern>, el: NodeId, m: &Mark) {
	if m.needs {
		ui.add_class(el, "need");
		ui.set_attr(el, "data-tone", m.tone);
	}
}

/// Mounts tab `tab`'s card into `tabs` (the drawer's cards): its last
/// picture ([`super::thumbs`], painted by [`paint_cards`]) or, before it
/// showed, its icon large; its status chip over the picture; its icon,
/// title, directory and, split, pane count under it. A tap shows the tab, a
/// long press opens its menu.
fn card(ui: &mut stencil_ui::Ui<Tern>, tabs: NodeId, tab: &TabItem) {
	let row = &tab.row;
	let index = row.index;
	let sub = tab.sub.as_str();
	let c = ui!(ui, tabs =>
		<button class="dw-tcard tp-press" class:on={row.on} data-tab={row.id.to_string()}
			aria-current={if row.on { "true" } else { "false" }}
			aria-label={if let Some(m) = &tab.mark { tr!(
						"phone.shell.tab_description_with_status",
						title = &row.title,
						sub = sub,
						status = &m.words,
					) } else { tr!("phone.shell.tab_description", title = &row.title, sub = sub) }}
			on:click={move |app: &mut Tern, _| show_tab(app, index)}>
			<span ref=shot class="dw-shot" class:blank={!tab.shot}><span ref=big class="dw-big"/></span>
			<span ref=cap class="dw-cap">
				<span ref=dk class="dw-dk"/>
				<span class="dw-tx"><span class="dw-tt">{row.title.clone()}</span><span class="dw-sub">{sub.to_owned()}</span></span>
			</span>
		</button>
	);
	ui.on(c.root, stencil_ui::EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
		if ev.button == PointerButton::Secondary {
			tabbar::tab_press(app, index, ev);
		}
	});
	if let Some(m) = &tab.mark {
		ui!(ui, c.shot => <span class="dw-mark" data-tone={m.tone}>{m.words.clone()}</span>);
		need(ui, c.root, m);
	}
	if row.panes > 1 {
		ui!(ui, c.cap => <span class="dw-np" title={tr!("phone.shell.pane_count", count = row.panes)}>{row.panes.to_string()}</span>);
	}
	deck::mount(ui, c.dk, &row.deck, None);
	if !tab.shot {
		deck::mount(ui, c.big, &row.deck, None);
	}
	tabbar::color(ui, c.root, row.color);
}

/// Paints each card's picture under `spaces` from the tabs' last stills.
fn paint_cards(app: &mut Tern, spaces: NodeId) {
	if !app.phone_ui.bar.cards {
		return;
	}
	let Ok(cards) = app.ui.query_all(".dw-tcard") else {
		return;
	};
	for card in cards {
		if !app.ui.ancestors(card).any(|a| a == spaces) {
			continue;
		}
		let Some(tab) = (match app.ui.attr(card, "data-tab") {
			Some(stencil_ui::AttrValue::Str(t)) => t.parse::<u64>().ok(),
			_ => None,
		}) else {
			continue;
		};
		let Some(shot) = app.ui.children(card).first().copied() else {
			continue;
		};
		let focus = app.session.tab_by_id(tab).map(|t| t.focus);
		let thumb = focus
			.and_then(|pane| app.thumbs.pane_painter(tab, pane))
			.or_else(|| app.thumbs.painter(tab));
		if let Some(thumb) = thumb {
			app.ui.set_painted(shot, Cover(thumb));
		}
	}
}

/// How much a card's picture is enlarged past fitting its width: it shows
/// the pane's top-left, readable, as a live card would (the Watch card's
/// too, [`super::phone_watch`]).
pub(super) const COVER_ZOOM: f32 = 1.6;

/// A card's picture: its tab's focused pane fitted to the card's width,
/// enlarged by [`COVER_ZOOM`] from its top-left and cropped to the card.
struct Cover(super::thumbs::Thumb);

impl stencil_ui::Painted for Cover {
	fn paint(&mut self, cx: &mut stencil_ui::PaintCx<'_>) {
		let card = cx.content;
		cx.scene.push_clip(card, stencil_ui::gfx::Radii::ZERO);
		cx.content = stencil_ui::gfx::Rect::from_origin_size(card.origin(), card.size() * COVER_ZOOM);
		self.0.paint(cx);
		cx.content = card;
		cx.scene.pop_clip();
	}
}

/// The drawer's mounted parts (its search fills them).
pub(super) const fn drawer_parts(app: &Tern) -> Drawer {
	app.phone_ui.bar.drawer
}

/// Opens the drawer with its tabs as cards (Overview).
pub(super) fn show_cards(app: &mut Tern) {
	open(app);
	if !app.phone_ui.bar.cards {
		toggle_cards(app);
	}
}

/// Shows the drawer's tabs as cards, or as rows again: the shown tab's
/// picture is taken first, so its card shows it as it is now.
fn toggle_cards(app: &mut Tern) {
	app.phone_ui.bar.cards = !app.phone_ui.bar.cards;
	touch::haptic(app, Haptic::Selection);
	if app.phone_ui.bar.cards
		&& let Some((tab, panes)) = app.stage.laid().map(|(tab, panes)| (tab, panes.to_vec()))
	{
		super::thumbs::take(app, tab, &panes);
		// The still develops at the next paint: list it once it has.
		app.ui.after(80.0, |app: &mut Tern| {
			app.phone_ui.bar.listed = None;
			app.render();
		});
	}
	app.phone_ui.bar.listed = None;
	sync_drawer(app);
}

/// Folds session `id`'s tabs away in the drawer, or shows them.
fn fold(app: &mut Tern, id: u64) {
	let folded = app.session.space_of(id).is_some_and(|s| s.folded);
	app.session.set_folded(id, !folded);
	touch::haptic(app, Haptic::Selection);
	app.render();
}

/// Parks tab `id`'s panes (its row's swipe): they wait in Parked for
/// later, and the tab goes.
fn park_tab(app: &mut Tern, id: u64) {
	let Some(leaves) = app.session.tab_by_id(id).map(|t| t.root.leaves()) else {
		return;
	};
	park_panes(app, &leaves);
}

/// Parks `panes` (their row's swipe): they wait in Parked for later.
fn park_panes(app: &mut Tern, panes: &[u64]) {
	for &pane in panes {
		super::park::park(app, pane);
	}
	touch::haptic(app, Haptic::Light);
	app.render();
}

/// Closes `target` (its row's swipe), asking first when it runs something;
/// a locked session refuses.
fn close_swiped(app: &mut Tern, target: Target) {
	guard::close(app, target);
	app.render();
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
	if app.phone_ui.bar.open {
		close(app);
	} else {
		open(app);
	}
}

/// Android Back after transient dismissal: closes the open drawer, else
/// goes up a level of a child page ([`super::phone_nav::back`]), else (at
/// the pane's root) opens the drawer.
pub fn back(app: &mut Tern) -> bool {
	if !app.phone_ui.bar.on {
		return false;
	}
	app.phone_ui.bar.press = None;
	end_drag(app);
	if super::phone_hosts::is_open(app) {
		super::phone_hosts::close(app);
		return true;
	}
	if !app.phone_ui.bar.open && super::phone_nav::back(app) {
		return true;
	}
	toggle(app);
	true
}

/// Slides the drawer in, the keyboard in it; transient menus, the palette
/// and the inbox close.
pub fn open(app: &mut Tern) {
	if !app.phone_ui.bar.on || app.phone_ui.bar.open {
		return;
	}
	menus::close(app);
	palette::close(app);
	if inbox::is_open(app) {
		inbox::close(app);
	}
	sync_drawer(app);
	app.phone_ui.bar.prev = app
		.ui
		.focused()
		.filter(|&f| !within(app, f, app.phone_ui.bar.drawer.root));
	set_open(app, true);
	let root = app.phone_ui.bar.drawer.root;
	app.ui.focus(root);
}

/// Slides the drawer out and gives the keyboard back to what had it.
pub fn close(app: &mut Tern) {
	if !app.phone_ui.bar.open {
		return;
	}
	super::phone_search::end(app);
	super::phone_swipe::close(app);
	set_open(app, false);
	let prev = app.phone_ui.bar.prev.take();
	stage::return_focus(app, prev);
}

/// Shows the drawer open or closed; a closed one hides from assistive tech
/// and the keyboard once it slid out of sight.
fn set_open(app: &mut Tern, open: bool) {
	app.phone_ui.bar.open = open;
	app.phone_ui.bar.seq = app.phone_ui.bar.seq.wrapping_add(1);
	stop_settling(app);
	// Closed, its clocks stand still; opening moves them on ([`sync`]).
	if !open && let Some(timer) = app.phone_ui.bar.tick.take() {
		app.ui.cancel_timer(timer);
	}
	let (win, d, menu) = (app.phone_ui.bar.win, app.phone_ui.bar.drawer, app.phone_ui.bar.bar.menu);
	let ui = &mut app.ui;
	// Only these four surfaces change. An ancestor state on <html> makes
	// the transcript participate in every drawer transition's restyle.
	for node in [win, d.root, d.scrim, d.edge] {
		ui.toggle_class(node, "tn-dw", open);
	}
	ui.set_attr(menu, "aria-expanded", if open { "true" } else { "false" });
	ui.set_attr(d.root, "aria-hidden", if open { "false" } else { "true" });
	// Modal only while open: closed, it keeps its box under the window card,
	// and a standing `aria-modal` read as an open sheet over the whole screen
	// (kit toasts hold while one covers their spot).
	ui.set_attr(d.root, "aria-modal", if open { "true" } else { "false" });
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
	let seq = app.phone_ui.bar.seq;
	app.ui
		.after(SLIDE_MS.max(app.phone_ui.bar.settle_ms), move |app: &mut Tern| {
			if app.phone_ui.bar.seq == seq && !app.phone_ui.bar.open && app.phone_ui.bar.drag.is_none()
			{
				let root = app.phone_ui.bar.drawer.root;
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
	let d = app.phone_ui.bar.drawer;
	[d.root, d.scrim, app.phone_ui.bar.win]
}

/// Keeps the edge strip off the screen's edge while a chat's composer
/// stands open over the keyboard (`composing`): the composer runs to the
/// edge there, + at its start, and a finger landing on it is the
/// composer's, never a drawer pull. The menu button still opens the drawer.
pub(super) fn edge_yields(app: &mut Tern, composing: bool) {
	let edge = app.phone_ui.bar.drawer.edge;
	app.ui.toggle_class(edge, "ph-composing", composing);
}

/// A press on the edge strip: in a child page the page follows the
/// pointer off ([`super::phone_nav::edge_down`]); at the pane's root the
/// drawer follows it out.
fn edge_down(app: &mut Tern, ev: &mut Event) {
	if !app.phone_ui.bar.on || app.phone_ui.bar.open || ev.button != PointerButton::Primary {
		return;
	}
	if super::phone_nav::edge_down(app, ev) {
		return;
	}
	ev.prevent();
	app.ui.set_pointer_capture(ev.current);
	begin(app, 0.0, ev);
}

/// The pointer moving on the edge strip: an edge pop's, else the drawer's.
fn edge_move(app: &mut Tern, ev: &mut Event) {
	if !super::phone_nav::edge_move(app, ev) {
		press_move(app, ev);
	}
}

/// The pointer let go of the edge strip: an edge pop's, else the drawer's.
fn edge_up(app: &mut Tern, ev: &mut Event) {
	if !super::phone_nav::edge_up(app) {
		release(app, ev);
	}
}

/// The system took the edge strip's pointer: an edge pop's, else the
/// drawer's.
fn edge_cancel(app: &mut Tern, ev: &mut Event) {
	if !super::phone_nav::edge_cancel(app) {
		cancel(app, ev);
	}
}

/// A press on the open drawer or the scrim: a drag once it travels sideways
/// toward the edge ([`press_move`]).
fn press(app: &mut Tern, ev: &mut Event) {
	if app.phone_ui.bar.open && ev.button == PointerButton::Primary {
		app.phone_ui.bar.press = Some(stencil_math::Vec2::new(ev.x, ev.y));
	}
}

/// The pointer moving after a press: follows a drag, or starts one from a
/// press that went [`SLOP`] px toward the edge, more across than down.
fn press_move(app: &mut Tern, ev: &mut Event) {
	if app.phone_ui.bar.drag.is_some() {
		follow_drag(app, ev.x, ev.time);
		return;
	}
	let Some(at) = app.phone_ui.bar.press else {
		return;
	};
	let d = stencil_math::Vec2::new(ev.x, ev.y) - at;
	if d.x < -SLOP && d.x.abs() > d.y.abs() {
		app.phone_ui.bar.press = None;
		app.ui.set_pointer_capture(ev.current);
		begin(app, 1.0, ev);
		if let Some(drag) = &mut app.phone_ui.bar.drag {
			drag.x0 = at.x;
		}
		follow_drag(app, ev.x, ev.time);
	}
}

/// Starts a drag at `from` (how far out the drawer is).
fn begin(app: &mut Tern, from: f32, ev: &Event) {
	stop_settling(app);
	sync_drawer(app);
	let root = app.phone_ui.bar.drawer.root;
	app.ui.remove_attr(root, "hidden");
	for node in moving(app) {
		app.ui.add_class(node, "ph-drag");
	}
	let width = app.ui.rect(root).w.max(1.0);
	app.phone_ui.bar.drag = Some(Drag::new(from, ev.x, width, ev.time));
}

/// Moves the drawer with the pointer at `x` (document time `t`).
fn follow_drag(app: &mut Tern, x: f32, t: f64) {
	let Some(mut drag) = app.phone_ui.bar.drag else {
		return;
	};
	drag.follow(x, t);
	app.phone_ui.bar.drag = Some(drag);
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
/// [`FLING`], else by how far out it is) on a spring carrying the finger's
/// velocity ([`settle`]), with a light impact when it changed; a press that
/// never dragged is forgotten (a tap on the scrim closes on its click).
fn release(app: &mut Tern, _: &mut Event) {
	app.phone_ui.bar.press = None;
	let Some(drag) = app.phone_ui.bar.drag else {
		return;
	};
	let open = drag.settles_open(FLING);
	let changed = open != app.phone_ui.bar.open;
	settle(app, &drag, open);
	if changed {
		touch::haptic(app, Haptic::Light);
	}
}

/// Lands a released `drag` open or closed on a spring from where the finger
/// left the drawer, at the finger's speed: smooth, a little bounce on a hard
/// fling open (WWDC18 *Designing Fluid Interfaces*). The parts keep
/// `.ph-drag` (no CSS transition) while the spring runs, then rest on the
/// open state's own styles.
fn settle(app: &mut Tern, drag: &Drag, open_it: bool) {
	let to = if open_it { 1.0 } else { 0.0 };
	let x0 = f64::from(drag.at) - to;
	let width = drag.width.max(1.0);
	let v0 = f64::from(drag.speed()) * 1000.0 / f64::from(width);
	let springy = x0.abs() >= 1e-3 || v0.abs() >= 1e-2;
	let zeta = if open_it && v0 > HARD_FLING {
		FLING_ZETA
	} else {
		1.0
	};
	let spring = SpringParams::from_response(SETTLE_RESPONSE, zeta);
	let mut runs: [(Vec<_>, f64); 3] = Default::default();
	if springy {
		for (part, run) in runs.iter_mut().enumerate() {
			*run = fling::spring_frames_from(
				spring,
				DVec2::new(x0, 0.0),
				DVec2::new(v0, 0.0),
				SAMPLE_HZ,
				|o| {
					#[expect(clippy::cast_possible_truncation, reason = "a drawer's progress")]
					let at = (to + o.x) as f32;
					drawer_frame(part, at, width)
				},
			);
		}
	}
	let ms = runs[0].1;
	app.phone_ui.bar.settle_ms = ms;
	app.phone_ui.bar.drag = None;
	for node in moving(app) {
		app.ui
			.style(node)
			.clear(P::Transform)
			.clear(P::Opacity)
			.clear(P::BorderRadius);
	}
	match (open_it, app.phone_ui.bar.open) {
		(true, false) => open(app),
		(false, true) => close(app),
		// Slid back without changing: a closed drawer hides once it lands.
		(false, false) => set_open(app, false),
		(true, true) => stop_settling(app),
	}
	app.phone_ui.bar.settle_ms = 0.0;
	if !springy {
		for node in moving(app) {
			app.ui.remove_class(node, "ph-drag");
		}
		return;
	}
	let nodes = moving(app);
	for (node, (keys, ms)) in nodes.into_iter().zip(runs) {
		app.ui.add_class(node, "ph-drag");
		let anim = app
			.ui
			.animate(node, keys, timing(ms, TimingFunction::Linear, Fill::Backwards));
		app.phone_ui.bar.settling.push(anim);
	}
	let seq = app.phone_ui.bar.seq;
	app.ui.after(ms, move |app: &mut Tern| {
		if app.phone_ui.bar.seq == seq && app.phone_ui.bar.drag.is_none() {
			stop_settling(app);
		}
	});
}

/// One frame of a settling spring for part `part` of [`moving`] with the
/// drawer `at` of the way out (`width` px wide): the drawer from a little
/// behind, the scrim's shade, the window's card sliding off as it shrinks
/// and rounds (as [`follow_drag`] places them).
fn drawer_frame(part: usize, at: f32, width: f32) -> Frame {
	match part {
		0 => {
			Frame::new().set(P::Transform, format!("translateX({:.2}px)", (at - 1.0) * width * DEPTH))
		},
		1 => Frame::new().set(P::Opacity, format!("{:.3}", at.clamp(0.0, 1.0))),
		_ => {
			let scale = 1.0 - SHRINK * at;
			Frame::new()
				.set(P::Transform, format!("translateX({:.2}px) scale({scale:.4})", at * width))
				.set(P::BorderRadius, format!("{:.1}px", ROUND * at.max(0.0)))
		},
	}
}

/// Stops a settling spring: the parts rest on the open state's styles and
/// take their CSS transitions again.
fn stop_settling(app: &mut Tern) {
	let runs = std::mem::take(&mut app.phone_ui.bar.settling);
	if runs.is_empty() {
		return;
	}
	for anim in runs {
		app.ui.anim_cancel(anim);
	}
	if app.phone_ui.bar.drag.is_none() {
		for node in moving(app) {
			app.ui.remove_class(node, "ph-drag");
		}
	}
}

/// The system took the pointer: keep the state from before the drag, never
/// treat cancellation as a fling. Android may finish a Back gesture next.
fn cancel(app: &mut Tern, _: &mut Event) {
	app.phone_ui.bar.press = None;
	end_drag(app);
}

/// Ends a drag: the drawer and the rest let go of the pointer's offsets and
/// slide from there to where the open state puts them.
fn end_drag(app: &mut Tern) {
	if app.phone_ui.bar.drag.take().is_none() {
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
	if !app.phone_ui.bar.open {
		// Slid back in without opening: out of sight again once it lands.
		set_open(app, false);
	}
}

// ------------------------------------------------------------------ automation

/// What the shell shows (automation state): `back` names the levels above
/// where the focused pane is, root first.
pub fn state(app: &Tern) -> Value {
	let back: Vec<String> = super::phone_nav::here(app)
		.into_iter()
		.map(|c| c.label)
		.collect();
	json!({
		"on": app.phone_ui.bar.on,
		"client": client(app),
		"drawer": app.phone_ui.bar.open,
		"back": back,
		"hello": app.phone_ui.bar.greets,
		"connecting": app.phone_ui.bar.waits.as_ref().map(|(name, _)| name),
	})
}

/// The phone shell's world command (see `world`).
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Makes the window a client that runs no programs of its own, as the
	/// iOS app is: until a host is added, it offers to connect one.
	#[op("phone no-host")]
	NoHost,
	/// Relaunches onto a saved remote host at the address (`user@name`): the
	/// host the window showed last, on its way back, as the iOS app's cold
	/// launch finds it (its welcome reconnects; no Add remote host dialog).
	/// `remote state` moves it on.
	#[op("phone returning {address}")]
	Returning(String),
	/// Makes the window the phone client, as the iOS app is (bare: on), or
	/// not: at most 600 px wide, it takes the phone shell.
	///
	/// Last, so `phone no-host` is never read as a switch.
	#[op("phone [{on}]")]
	Phone(Option<OnOff>),
}

impl Script {
	/// Runs it and settles.
	#[cfg(native)]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::NoHost => app.phone_ui.bar.hostless = true,
			Self::Returning(address) => {
				app.session
					.stage_host(address)
					.map_err(CommandError::Failed)?;
			},
			Self::Phone(on) => app.phone_ui.bar.client = on.is_none_or(OnOff::on),
		}
		app.render();
		Ok(Settle::After(450.0))
	}
}
