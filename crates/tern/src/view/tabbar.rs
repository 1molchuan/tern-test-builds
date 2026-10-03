//! The tabs of every layout, and the tab bar and status line (see
//! [`Layout`]).
//!
//! [`tab_rows`] is what a tab shows anywhere (the sidebar's rows too):
//! its Deck icon (`deck`), color label ([`color`]), title, the focused
//! pane's directory, pane
//! count, an unseen alert or a live dot, else the tab's shortcut
//! ([`meta`]); while ⌥ alone is held, its number instead, the digit ⌥N
//! picks it by ([`number`], [`show_numbers`]). One `#tabbar` serves every
//! layout (`vtabs` has the orientation rule; rail with vertical tabs makes
//! it the tab column's head): its tabs, a new-tab button and the pane tools,
//! which `layouts.css` (studio: `studio.css`) places and styles per layout
//! (`html.lay-*`) and hides where a layout leaves them out. Tabs take
//! dropped panes
//! (`panedrag::attach_tab`) and are dragged to new places
//! ([`tabdrag`]). `#statusline` holds the focused pane's
//! directory, last run, scrollback and size while the status bar shows
//! ([`Session::status_bar`], `html.tn-status`). Both rebuild only when what
//! they show changes.
//!
//! In the float layout the tab pill fades while you type into a grid
//! ([`typed`]) and returns when the pointer moves.
//!
//! **Motion** (none under reduced motion). When
//! tabs open, close or move, each tab that stays slides from where it shows
//! (a dragged tab: where it was let go)
//! to its new place (FLIP on `transform`) and, where the active tab is a
//! floating fill (float, tiles, studio), the fill glides from the tab
//! that was active to the new one as a `.tb-pill`, changing width on the
//! way (the tabs' own fill hides meanwhile, `.tb-tabs.flying`); both ride
//! [`TAB_SPRING`], critically damped (~280 ms, no
//! overshoot). A new tab's contents drift in from the right as they fade
//! in ([`ARRIVE_MS`]); a closed tab's last frame fades out in place
//! ([`LEAVE_MS`]) while its neighbors close the gap. Another session's
//! tabs swap in sequence: the old fade out, a beat, the new fade in
//! ([`SWAP_OUT_MS`]). Selecting another tab glides the fill the same way
//! (`update_tabs`); a title or a status change snaps.

use stencil_kit::{
	DotState, Kbd, Kbds, StatusDot,
	motion::{Frame, OUT, Pin, flip_spring, frames, reveal_spring, timing, translate},
};
use stencil_ui::{
	Component, Event, EventKind, InlineStyle, Key, NodeId, PointerButton, TimerId,
	anim::{AnimId, Fill, KeyframeSpec},
	css::{Keyword, Property, TimingFunction},
	gfx::Rect,
	ui,
};

use super::{
	Tern,
	commands::Command,
	deck::{self, Deck},
	keymap, menus, palette, panedrag,
	tabdrag::{self, List},
};
use crate::{
	session::{Alert, Session, TabColor, display_path, duration},
	settings::Layout,
};

/// The tabs' and the active fill's slides: a critically damped spring,
/// ω ≈ 23 rad/s (stiffness ω², damping 2ω), τ ≈ 43 ms: 90 % in ~170 ms,
/// 98 % in 250 ms, no overshoot.
pub(super) const TAB_SPRING: (f64, f64) = (529.0, 46.0);
/// How long a new tab's contents take to come in (ms; opaque at 60 %).
const ARRIVE_MS: f64 = 250.0;
/// How far right of its place a new tab's contents start (px).
const ARRIVE_DX: f64 = 12.0;
/// How long a closed tab's last frame takes to fade out (ms).
const LEAVE_MS: f64 = 160.0;
/// Another session's tabs: the old contents fade out (ms), the strip rests
/// empty (ms), the new contents fade in (ms).
const SWAP_OUT_MS: f64 = 80.0;
/// See [`SWAP_OUT_MS`].
const SWAP_GAP_MS: f64 = 80.0;
/// See [`SWAP_OUT_MS`].
const SWAP_IN_MS: f64 = 160.0;

/// One tab, as the sidebar and the tab bar show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabRow {
	/// Its tab's id (stable across closes and moves, unlike `index`).
	pub id:    u64,
	/// Its index into [`Session::tabs`] (what selecting it passes).
	pub index: usize,
	/// Title.
	pub title: String,
	/// Its color label.
	pub color: Option<TabColor>,
	/// The focused pane's directory, and the pane count when split.
	pub sub:   String,
	/// Pane count.
	pub panes: usize,
	/// Active.
	pub on:    bool,
	/// One of its panes is [busy](crate::session::Pane::busy).
	pub busy:  bool,
	/// An unseen alert.
	pub alert: Option<Alert>,
	/// Its Deck icon.
	pub deck:  Deck,
	/// How often another client changed it (each change flashes it).
	pub peer:  u32,
}

/// What the status line shows about the focused pane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
	/// Working directory, `~`-abbreviated.
	pub cwd:     String,
	/// Its git summary ([`super::place::git`]).
	pub git:     Option<crate::gitinfo::Summary>,
	/// The running command.
	pub running: Option<String>,
	/// The pane is [busy](crate::session::Pane::busy).
	pub busy:    bool,
	/// The last command: status and duration.
	pub last:    Option<(i32, String)>,
	/// Scrollback lines.
	pub lines:   usize,
	/// Grid size.
	pub size:    (u16, u16),
	/// The plugins' segments (`tern.chrome.status`), after the size.
	pub plugin:  Vec<crate::plugins::Segment>,
}

/// One mounted tab button and the parts [`fill`] changes in place.
#[derive(Clone, Copy, Debug)]
struct Item {
	/// `.tt`.
	root: NodeId,
	/// `.nm`, the title.
	nm:   NodeId,
	/// `.sub`, the second line.
	sub:  NodeId,
	/// `.mk`, the alert, live dot or shortcut.
	mk:   NodeId,
	/// Its Deck icon.
	dk:   Option<NodeId>,
}

/// The strip's motion under way: its animations, the gliding fill, closed
/// tabs fading out, and the timer that clears them.
#[derive(Debug, Default)]
struct Motion {
	/// Every animation it started.
	anims: Vec<AnimId>,
	/// `.tb-pill` and closed tabs' last frames.
	nodes: Vec<NodeId>,
	/// The end.
	timer: Option<TimerId>,
}

/// Mounted tab bar and status line refs.
#[derive(Default)]
pub struct Tabbar {
	/// `#tabbar`.
	bar:    NodeId,
	/// `.tb-in`, the strip (the float layout's pill).
	inner:  NodeId,
	/// `.tb-tabs`.
	tabs:   NodeId,
	/// The tab buttons, in tab order.
	items:  Vec<Item>,
	/// `#statusline` directory.
	cwd:    NodeId,
	/// `#statusline` git part.
	git:    NodeId,
	/// `#statusline` run state.
	run:    NodeId,
	/// `#statusline` scrollback lines.
	lines:  NodeId,
	/// `#statusline` grid size.
	size:   NodeId,
	/// `#statusline` plugin segments.
	plugin: NodeId,
	/// Tabs last shown.
	shown:  Option<Vec<TabRow>>,
	/// Status last shown.
	status: Option<Status>,
	/// The focused image block's facts last shown instead.
	facts:  Option<stencil_editor::ImageFacts>,
	/// `.tb-in.tn-typing` is set (float: the pill is hidden).
	typing: bool,
	/// The strip's motion under way.
	motion: Option<Motion>,
	/// The tabs overflow the strip (`.tb-tabs.over`).
	over:   bool,
	/// The tabs show their numbers ([`show_numbers`]).
	nums:   bool,
}

/// The current space's tabs' rows, in tab order; a plugin's
/// `tern.chrome.tab_title` titles them where it gives one.
pub fn tab_rows(s: &Session, plugins: &crate::plugins::Window) -> Vec<TabRow> {
	let retitle = plugins.formatters().tab;
	s.space_tabs(s.space)
		.into_iter()
		.map(|i| {
			let t = &s.tabs[i];
			let panes = t.root.leaves().len();
			let cwd = s
				.pane(t.focus)
				.map(|p| display_path(&p.cwd))
				.unwrap_or_default();
			let title = retitle
				.then(|| plugins.tab_title(&crate::plugins::TabInput::of(s, t)))
				.flatten();
			TabRow {
				id: t.id,
				index: i,
				title: title.unwrap_or_else(|| {
					if s.settings.layout == Layout::Studio {
						s.tab_caption(t)
					} else {
						s.tab_title(t)
					}
				}),
				color: t.color,
				sub: if panes > 1 {
					format!("{cwd} · {panes} panes")
				} else {
					cwd
				},
				panes,
				on: i == s.active,
				busy: s.tab_busy(t),
				alert: s.tab_alert(t),
				deck: Deck::of(s, t),
				peer: s.peer_changes(t.id),
			}
		})
		.collect()
}

/// The tab buttons by tab id (orientation switches animate them).
pub fn tab_nodes(app: &Tern) -> Vec<(u64, NodeId)> {
	let s = &app.session;
	let rows = app.tabbar.shown.as_deref().unwrap_or_default();
	rows
		.iter()
		.zip(&app.tabbar.items)
		.filter(|(row, _)| s.tabs.iter().any(|t| t.id == row.id))
		.map(|(row, item)| (row.id, item.root))
		.collect()
}

/// The tab buttons' container (the session button mounts before it).
pub const fn tabs_host(app: &Tern) -> NodeId {
	app.tabbar.tabs
}

/// Tab `index`'s shortcut (the keymap's: `⌘1` … `⌘9`, `Ctrl+Shift+1` …
/// `Ctrl+Shift+0` on PCs; none past that).
pub fn hint(index: usize) -> String {
	keymap::shown_label(&keymap::Action::Tab(index))
}

/// Mounts the number badge of the current session's `nth` tab into `tab` before
/// `before` (appended without one).
///
/// A kit keycap with the digit ⌥N picks it by (`1`…`9`; none past nine), shown
/// while the tab lists show their numbers ([`show_numbers`]).
pub fn number(ui: &mut stencil_ui::Ui<Tern>, tab: NodeId, before: Option<NodeId>, nth: usize) {
	if nth >= 9 {
		return;
	}
	let cap = Kbd::default().key((nth + 1).to_string()).mount(ui, tab);
	ui.add_class(cap, "tn-num");
	ui.set_attr(cap, "aria-hidden", "true");
	ui.insert_before(tab, cap, before);
}

/// Whether the tab lists show their numbers ([`show_numbers`]).
pub const fn numbers(app: &Tern) -> bool {
	app.tabbar.nums
}

/// Shows or hides the tabs' numbers (`keys`: while ⌥ alone is held).
///
/// Sets `.tn-nums` on each tab list's host — the tab bar's tabs and `#sidebar`
/// (the vertical list) — only when it changes, so only those lists restyle.
pub fn show_numbers(app: &mut Tern, on: bool) {
	if app.tabbar.nums == on {
		return;
	}
	app.tabbar.nums = on;
	for host in [app.tabbar.tabs, app.regions.sidebar] {
		app.ui.toggle_class(host, "tn-nums", on);
	}
	// An auto-hidden tab column comes out to show them.
	super::sidebar::sync(app);
}

/// `#tabbar`.
pub const fn bar(app: &Tern) -> NodeId {
	app.tabbar.bar
}

/// Fills a tab's trailing meta: its alert, a live dot, else `hint`.
pub fn meta(
	ui: &mut stencil_ui::Ui<Tern>,
	host: NodeId,
	alert: Option<Alert>,
	busy: bool,
	hint: &str,
) {
	ui.clear_children(host);
	match alert {
		Some(Alert::Bell) => {
			ui!(ui, host => <span class="tn-alert bell" title="Rang the bell"/>);
		},
		Some(Alert::Done(0)) => {
			ui!(ui, host => <span class="tn-alert done" title="Command finished"/>);
		},
		Some(Alert::Done(status)) => {
			let title = format!("Command failed with {status}");
			ui!(ui, host => <span class="tn-alert failed" title={title}/>);
		},
		Some(Alert::Exited(status)) => {
			let title = format!("Exited with {status}");
			ui!(ui, host => <span class="tn-alert failed" title={title}/>);
		},
		Some(Alert::Waiting) => {
			ui!(ui, host => <span class="tn-alert waiting" title="Waiting for you"/>);
		},
		None if busy => {
			StatusDot::new(DotState::Live)
				.title("Running")
				.mount(ui, host);
		},
		None => {
			ui!(ui, host => <span class="hint">{hint.to_owned()}</span>);
		},
	}
}

/// Labels tab node `root` with `color` (`data-tc`, which tints its `.tn-tc`
/// dot and, where the active tab is a floating fill, the fill), or clears
/// it.
pub fn color(ui: &mut stencil_ui::Ui<Tern>, root: NodeId, color: Option<TabColor>) {
	match color {
		Some(c) => ui.set_attr(root, "data-tc", c.key()),
		None => ui.remove_attr(root, "data-tc"),
	}
}

/// A press on tab `index`: the middle button closes it; any other
/// activates it, and the secondary button then opens its menu.
///
/// A single press [`Session::holds_press`] (another session's tab, set to
/// stay) only flashes the tab (its menu would be the current tab's); a
/// double click switches.
///
/// [`Session::holds_press`]: crate::session::Session::holds_press
pub fn tab_press(app: &mut Tern, index: usize, ev: &mut Event) {
	if ev.button == PointerButton::Auxiliary {
		ev.prevent();
		ev.stop();
		if let Some(id) = app.session.tabs.get(index).map(|t| t.id) {
			super::guard::close(app, super::guard::Target::Tab(id));
		}
		return;
	}
	if ev.clicks < 2 && app.session.holds_press(index) {
		flash(app, ev.current);
		return;
	}
	app.session.select_tab(index);
	app.render();
	if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
		// The document's press handler would close the menu as a press
		// outside it.
		ev.stop();
		menus::tab_menu(app, ev.x, ev.y);
	}
}

/// How long a held press's flash fades (ms).
const FLASH_MS: f64 = 600.0;

/// Tints tab element `node` with the accent and fades it back: the press
/// on it was seen and kept the current session.
fn flash(app: &mut Tern, node: NodeId) {
	let keys = frames([
		Frame::new().set(Property::BackgroundColor, "rgb(from var(--accent) r g b/24%)"),
		Frame::new().set(Property::BackgroundColor, "rgb(from var(--accent) r g b/0%)"),
	]);
	app.ui
		.animate(node, keys, timing(FLASH_MS, OUT, Fill::None));
}

/// Where popovers about the active tab open: the active tab, in the
/// vertical list while it shows.
pub fn anchor(app: &Tern) -> NodeId {
	let s = &app.session;
	if super::vtabs::vertical(app)
		&& let Some(row) = s.tab().and_then(|t| super::vtabs::row(app, t.id))
	{
		return row;
	}
	s.space_tabs(s.space)
		.iter()
		.position(|&i| i == s.active)
		.and_then(|at| app.tabbar.items.get(at).map(|item| item.root))
		.unwrap_or(app.tabbar.tabs)
}

/// The shortest top bar (window px): a standard macOS title bar, so the
/// traffic lights fit at the smallest font (`--tn-bar` in `layouts.css`).
const MIN_TITLEBAR: f64 = 28.0;

/// The height the platform centers the traffic lights in (window px).
///
/// Each layout's top bar (the rail: above its first tab) at the frame's
/// zoom `zoom` ([`super::zoom::factor`]), at least [`MIN_TITLEBAR`].
pub fn titlebar_height(layout: Layout, zoom: f32) -> f64 {
	let px = match layout {
		Layout::Rail => 48.0,
		Layout::Float => 44.0,
		Layout::Tiles => 46.0,
		Layout::Studio => 38.0,
	};
	(px * f64::from(zoom)).max(MIN_TITLEBAR)
}

/// Mounts the tab bar and the status line (hidden until a layout shows
/// them).
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	let files = super::files::is_open(app);
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<nav id="tabbar" aria-label="Tabs">
			<div ref=inner class="tb-in">
				<div ref=tabs class="tb-tabs" role="tablist" aria-label="Tabs"/>
				<button class="icon-btn tb-add" title={Command::NewTab.title()} aria-label="New tab"
					on:click={|app: &mut Tern, _| Command::NewTab.run(app)}>
					<i:plus/><span class="lbl">"New tab"</span><Kbds keys={&Command::NewTab.keys()}/>
				</button>
				<button class="icon-btn tb-files tn-files-t" title={super::files::toggle_title(files)} aria-label="Files"
					aria-pressed={if files { "true" } else { "false" }}
					on:click={|app: &mut Tern, _| Command::Files.run(app)}>
					<i:files/><span class="lbl">"Files"</span><Kbds keys={&Command::Files.keys()}/>
				</button>
				<span class="tb-sp"/>
				<div class="tb-tools" role="group" aria-label="Blocks">
					<button class="icon-btn tn-files-t" title={super::files::toggle_title(files)} aria-label="Files"
						aria-pressed={if files { "true" } else { "false" }}
						on:click={|app: &mut Tern, _| Command::Files.run(app)}><i:files/></button>
					<button class="icon-btn" title={Command::SplitRight.title()} aria-label="Split right"
						on:click={|app: &mut Tern, _| Command::SplitRight.run(app)}><i:split/></button>
					<button class="icon-btn" title={Command::SplitDown.title()} aria-label="Split down"
						on:click={|app: &mut Tern, _| Command::SplitDown.run(app)}><i:split-down/></button>
					<button class="icon-btn" title={Command::Find.title()} aria-label="Find"
						on:click={|app: &mut Tern, _| Command::Find.run(app)}><i:search/></button>
					<button class="icon-btn tb-cmdk"
						title={format!("Run a command…  {}", keymap::shown_label(&keymap::Action::Palette))}
						aria-label="Run a command"
						on:click={|app: &mut Tern, _| palette::open(app)}><i:slash/></button>
				</div>
			</div>
		</nav>
	);
	let s = ui!(ui, body =>
		<footer id="statusline" aria-label="Focused pane">
			<span ref=cwd class="sl-cwd"/>
			<span ref=git class="tn-git sl-git" style="display:none"/>
			<span ref=run class="sl-run"/>
			<span class="tb-sp"/>
			<span ref=lines class="sl-n" title="Scrollback"/>
			<span ref=size class="sl-n" title="Columns × rows"/>
			<span ref=plugin class="sl-plugins"/>
		</footer>
	);
	tabdrag::attach(ui, r.tabs, List::Bar);
	// One Tab stop (the active tab); ← → Home End move to another, ⏎ / Space
	// select it (`strip_key`).
	stencil_kit::focus::roving_manual(ui, r.tabs, stencil_kit::focus::Axis::Row);
	ui.on(r.tabs, EventKind::KeyDown, strip_key);
	ui.on(body, EventKind::PointerMove, |app: &mut Tern, _| set_typing(app, false));
	app.tabbar = Tabbar {
		bar: r.root,
		inner: r.inner,
		tabs: r.tabs,
		cwd: s.cwd,
		git: s.git,
		run: s.run,
		lines: s.lines,
		size: s.size,
		plugin: s.plugin,
		..Tabbar::default()
	};
	super::inbox::badge(app, r.inner, None);
}

/// Moves keyboard focus to the tab list: the vertical list's active row
/// while tabs are vertical, else the strip's active tab.
pub fn focus_tabs(app: &mut Tern) {
	set_typing(app, false);
	if super::vtabs::vertical(app) {
		super::vtabs::focus_list(app);
		return;
	}
	let tabs = app.tabbar.tabs;
	stencil_kit::focus::rove(&mut app.ui, tabs);
	let on = app
		.tabbar
		.items
		.iter()
		.map(|i| i.root)
		.find(|&n| app.ui.has_class(n, "on"));
	if let Some(on) = on {
		stencil_kit::focus::focus(&mut app.ui, on);
	}
}

/// Esc with keyboard focus on a window chrome control (the tab bar, status
/// line, tab column, a pane header, the window controls): back to the
/// focused pane. False when focus is elsewhere.
pub fn escape_chrome(app: &mut Tern) -> bool {
	let on_chrome = app.ui.focused().is_some_and(|f| {
		app.ui
			.closest(f, "#tabbar,#statusline,#sidebar,.tn-head,.csd-ctl")
			.is_some()
	});
	if on_chrome {
		app.ui.blur();
		super::stage::focus_grid(app);
	}
	on_chrome
}

/// The strip's own keys beside its arrows (`focus::roving`): ↵ / Space go
/// to the selected tab's terminal, Esc too.
fn strip_key(app: &mut Tern, ev: &mut Event) {
	let m = ev.mods;
	if m.meta || m.ctrl || m.alt || !matches!(ev.key, Some(Key::Enter | Key::Space | Key::Escape)) {
		return;
	}
	// Other buttons in the strip (the session and host tabs) keep theirs.
	let Some(at) = app
		.ui
		.focused()
		.and_then(|f| app.tabbar.items.iter().position(|i| i.root == f))
	else {
		return;
	};
	ev.prevent();
	ev.stop();
	if ev.key != Some(Key::Escape)
		&& let Some(index) = tab_rows(&app.session, &app.plugins)
			.get(at)
			.map(|r| r.index)
	{
		app.session.select_tab(index);
		app.render();
	}
	app.ui.blur();
	super::stage::focus_grid(app);
}

/// Syncs the tabs and the status line.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("tabbar_sync").entered();
	let rows = tab_rows(&app.session, &app.plugins);
	if app.tabbar.shown.as_ref() != Some(&rows) {
		let before = app.tabbar.shown.take();
		if before.as_ref().is_none_or(|old| old.len() != rows.len()) {
			tracing::debug!(count = rows.len(), "tab views changed");
		}
		sync_tabs(app, &rows, before.as_deref());
		app.tabbar.shown = Some(rows);
	}
	sync_line(app);
}

/// Shows `#statusline` while the status bar is on (`html.tn-status`) and
/// fills it: the focused pane's status, or the focused image block's facts.
pub fn sync_line(app: &mut Tern) {
	let _span = tracing::trace_span!("status_line").entered();
	let html = app.ui.root();
	app.ui
		.toggle_class(html, "tn-status", app.session.status_bar());
	if let Some(facts) = focused_image(app) {
		if app.tabbar.facts.as_ref() != Some(&facts) {
			sync_image(app, &facts);
			app.tabbar.facts = Some(facts);
			app.tabbar.status = None;
		}
		return;
	}
	let status = status(&app.session, &app.plugins);
	if app.tabbar.status.as_ref() != Some(&status) || app.tabbar.facts.is_some() {
		app.tabbar.facts = None;
		sync_status(app, &status);
		app.tabbar.status = Some(status);
	}
}

/// The focused block's image facts while it shows an image (the status line
/// shows them in place of the terminal's).
fn focused_image(app: &Tern) -> Option<stencil_editor::ImageFacts> {
	app.session
		.focus_id()
		.and_then(|id| app.stage.file(id))
		.and_then(stencil_editor::FileView::image_facts)
}

/// Fills the status line with an image's facts: the pixel under the
/// pointer (or the frame), format and file size, dimensions and zoom.
fn sync_image(app: &mut Tern, facts: &stencil_editor::ImageFacts) {
	let t = &app.tabbar;
	let (cwd, git, run, lines, size) = (t.cwd, t.git, t.run, t.lines, t.size);
	let ui = &mut app.ui;
	super::place::git(ui, git, None);
	ui.set_text(cwd, &format!("{} · {}", facts.kind(), stencil_editor::human_size(facts.bytes)));
	ui.set_attr(cwd, "title", "Format and file size");
	ui.clear_children(run);
	ui.remove_class(run, "bad");
	ui.remove_class(run, "ok");
	match (facts.readout(), facts.frame) {
		(Some(readout), _) => {
			ui.append_text(run, &readout);
			ui.set_attr(run, "title", "Pixel under the pointer  ⇧⌘C copies its color");
		},
		(None, Some((at, of))) => {
			ui.append_text(run, &format!("Frame {at} / {of}"));
			ui.set_attr(run, "title", "Frame");
		},
		(None, None) => ui.set_attr(run, "title", ""),
	}
	ui.set_text(lines, &format!("{} × {}", facts.width, facts.height));
	ui.set_text(size, &format!("{:.0}%", facts.zoom));
}

/// Marks the strip `.over` while its tabs overflow it (the studio layout
/// fades its far edge); every frame, as the window resizes.
pub fn follow(app: &mut Tern) {
	let _span = tracing::trace_span!("tabbar_follow").entered();
	let host = app.tabbar.tabs;
	let over = {
		let ([sw, sh], [cw, ch]) = (app.ui.scroll_size(host), app.ui.client_size(host));
		sw > cw + 1.0 || sh > ch + 1.0
	};
	if over != app.tabbar.over {
		app.tabbar.over = over;
		app.ui.toggle_class(host, "over", over);
	}
}

/// The user typed into a grid: under the float layout the pill fades.
pub fn typed(app: &mut Tern) {
	if app.session.settings.layout == Layout::Float {
		set_typing(app, true);
	}
}

/// Sets `.tb-in.tn-typing` when it changes: on the pill itself, as a class
/// on `html` would re-match every element's selectors at each burst of
/// typing.
fn set_typing(app: &mut Tern, on: bool) {
	if app.tabbar.typing != on {
		app.tabbar.typing = on;
		app.ui.toggle_class(app.tabbar.inner, "tn-typing", on);
	}
}

/// The focused pane's status, with the plugins' segments for it.
pub fn status(s: &Session, plugins: &crate::plugins::Window) -> Status {
	s.focused().map_or_else(Status::default, |p| Status {
		plugin:  if plugins.formatters().status {
			plugins.status(&crate::plugins::PaneInput::of(s, p))
		} else {
			Vec::new()
		},
		cwd:     display_path(&p.cwd),
		git:     s.git_of(p.id).cloned(),
		running: p
			.running
			.as_ref()
			.map(|r| r.line.clone())
			.filter(|l| !l.is_empty()),
		busy:    p.busy(),
		last:    p.last.as_ref().map(|l| (l.status, duration(l.took))),
		lines:   p.term.as_ref().map_or(0, |t| t.screen().history_len()),
		size:    p
			.term
			.as_ref()
			.map_or((0, 0), |t| (t.screen().cols(), t.screen().rows())),
	})
}

/// Syncs the tab buttons with `rows` (`before`: the rows shown until now,
/// whose decks the new ones animate from): in place while the same tabs
/// show in the same order (so motion under way carries on through a title
/// or status change), else rebuilt.
fn sync_tabs(app: &mut Tern, rows: &[TabRow], before: Option<&[TabRow]>) {
	match before {
		Some(b)
			if b.len() == rows.len()
				&& b
					.iter()
					.zip(rows)
					.all(|(o, n)| o.id == n.id && o.index == n.index) =>
		{
			update_tabs(app, rows, b);
		},
		_ => rebuild_tabs(app, rows, before),
	}
}

/// Refills the tab buttons of the same tabs in place. Selecting another
/// tab lands any motion under way and, where the active tab is a floating
/// fill, glides the fill there ([`glide`]).
fn update_tabs(app: &mut Tern, rows: &[TabRow], before: &[TabRow]) {
	let selected = rows.iter().zip(before).any(|(n, o)| n.on != o.on);
	let layout = app.session.settings.layout;
	let from = if selected {
		end_motion(app);
		(pill_layout(layout) && !app.ui.reduced_motion)
			.then(|| active_box(app, before))
			.flatten()
	} else {
		None
	};
	for (i, (row, old)) in rows.iter().zip(before).enumerate() {
		if row != old {
			let post = i > 0 && rows[i - 1].on;
			let mut item = app.tabbar.items[i];
			fill(&mut app.ui, &mut item, row, i, post, Some(old), false);
			app.tabbar.items[i] = item;
		}
	}
	// A hidden strip (laid out at no size) has nothing to glide.
	if let Some(from) = from
		&& let Some(to) = active_box(app, rows)
		&& from.w > 0.0
		&& to.w > 0.0
	{
		let mut motion = Motion::default();
		let ms = glide(&mut app.ui, app.tabbar.tabs, layout, &mut motion, from, to);
		motion.timer = Some(app.ui.after(ms, end_motion));
		app.tabbar.motion = Some(motion);
	}
	if selected {
		let tabs = app.tabbar.tabs;
		stencil_kit::focus::rove(&mut app.ui, tabs);
	}
}

/// The active tab's box among `rows` (the tabs the strip shows), as
/// [`placed`] measures it.
fn active_box(app: &mut Tern, rows: &[TabRow]) -> Option<Rect> {
	let on = rows.iter().find(|r| r.on)?.id;
	placed(app, rows)
		.into_iter()
		.find_map(|(id, r)| (id == on).then_some(r))
}

/// Rebuilds the tab buttons.
fn rebuild_tabs(app: &mut Tern, rows: &[TabRow], before: Option<&[TabRow]>) {
	let host = app.tabbar.tabs;
	end_motion(app);
	// The strip animates from tabs it showed (the first showing just
	// appears).
	let before = before.filter(|b| !app.ui.reduced_motion && !b.is_empty() && !rows.is_empty());
	let was = before.map(|b| placed(app, b)).unwrap_or_default();
	let active_was = before
		.and_then(|b| b.iter().find(|r| r.on))
		.and_then(|r| was.iter().find(|(id, _)| *id == r.id))
		.copied();
	// Closed tabs' buttons stay, out of the flow at their last place, to
	// fade out; the rest go (the strip holds nothing else: `end_motion`
	// took the last motion's nodes).
	let mut leaving = Vec::new();
	for (i, &Item { root: node, .. }) in app.tabbar.items.iter().enumerate() {
		let old = before
			.and_then(|b| b.get(i))
			.filter(|old| !rows.iter().any(|new| new.id == old.id));
		match old.and_then(|old| was.iter().find(|(id, _)| *id == old.id)) {
			Some(&(_, r)) => {
				app.ui.remove_class(node, "on");
				app.ui.add_class(node, "leaving");
				app.ui.set_attr(node, "aria-hidden", "true");
				app.ui.set_attr(node, "aria-selected", "false");
				app.ui.set_attr(node, "disabled", true);
				app.ui.set_style(
					node,
					InlineStyle::new()
						.with(Property::Position, Keyword::Absolute)
						.with(Property::Left, r.x)
						.with(Property::Top, r.y)
						.with(Property::Width, r.w)
						.with(Property::Height, r.h),
				);
				leaving.push(node);
			},
			None => app.ui.remove(node),
		}
	}
	let ui = &mut app.ui;
	app.tabbar.items.clear();
	for (i, row) in rows.iter().enumerate() {
		let (index, id) = (row.index, row.id);
		let r = ui!(ui, host =>
			<button class="tt" role="tab"
				on:click={move |app: &mut Tern, _| { app.session.select_tab(index); app.render(); }}>
				<span class="tn-tc" aria-hidden="true"/>
				<span class="tx"><span ref=nm class="nm"/><span ref=sub class="sub"/></span>
				<span ref=mk class="mk"/>
			</button>
		);
		number(ui, r.root, Some(r.mk), i);
		panedrag::attach_tab(ui, r.root, index);
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			// A plain primary press selects on `on:click`, unless it drags
			// the tab to another place.
			if ev.button != PointerButton::Primary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
				tab_press(app, index, ev);
			} else {
				tabdrag::arm(app, List::Bar, id, ev);
			}
		});
		let mut item = Item { root: r.root, nm: r.nm, sub: r.sub, mk: r.mk, dk: None };
		let old = before.and_then(|b| b.iter().find(|p| p.id == row.id));
		fill(ui, &mut item, row, i, i > 0 && rows[i - 1].on, old, true);
		app.tabbar.items.push(item);
	}
	stencil_kit::focus::rove(&mut app.ui, host);
	if before.is_some() {
		animate_tabs(app, rows, &was, active_was, &leaving);
	}
}

/// Fills tab button `item` (the `i`th) with `row`; `post`: it follows the
/// active tab; `old`: what the same tab showed before (its deck animates
/// from that one's); `fresh`: the button was just mounted (else parts that
/// match `old` stay as they are).
fn fill(
	ui: &mut stencil_ui::Ui<Tern>,
	item: &mut Item,
	row: &TabRow,
	i: usize,
	post: bool,
	old: Option<&TabRow>,
	fresh: bool,
) {
	let keys = hint(i);
	let root = item.root;
	ui.toggle_class(root, "on", row.on);
	// `.post`: the tab right after the active one drops its leading
	// hairline (layouts that separate tabs with one).
	ui.toggle_class(root, "post", post);
	// Another client changed it: one flash per change (the two classes
	// alternate so each change restarts the animation).
	if row.peer > 0 && old.is_none_or(|o| o.peer != row.peer) {
		ui.add_class(root, "tn-pc");
		ui.toggle_class(root, "odd", row.peer % 2 == 1);
	}
	ui.set_attr(root, "aria-selected", if row.on { "true" } else { "false" });
	ui.set_attr(root, "aria-label", row.title.clone());
	color(ui, root, row.color);
	let programs = row.deck.describe();
	let title = if keys.is_empty() {
		format!("{} · {programs}", row.title)
	} else {
		format!("{} · {programs}  {keys}", row.title)
	};
	ui.set_attr(root, "title", title);
	ui.set_text(item.nm, &row.title);
	ui.set_text(item.sub, &row.sub);
	let was = old.map(|o| &o.deck);
	if fresh || was != Some(&row.deck) {
		if let Some(dk) = item.dk.take() {
			ui.remove(dk);
		}
		let dk = deck::mount(ui, root, &row.deck, was);
		let first = ui.children(root).first().copied();
		ui.insert_before(root, dk, first);
		item.dk = Some(dk);
	}
	if fresh || old.is_none_or(|o| o.alert != row.alert || o.busy != row.busy) {
		meta(ui, item.mk, row.alert, row.busy, &keys);
	}
}

/// Every shown tab's box in the strip's content coordinates (what an
/// absolutely placed child of `.tb-tabs` uses, in its px at the frame's
/// zoom: what its styles and animations write), by tab id: its place, or
/// where a drag that just dropped left it ([`tabdrag::shift`]).
fn placed(app: &mut Tern, rows: &[TabRow]) -> Vec<(u64, Rect)> {
	let host = app.tabbar.tabs;
	let zoom = app.ui.current_zoom(host);
	rows
		.iter()
		.zip(&app.tabbar.items)
		.map(|(row, item)| {
			let [x, y] = app.ui.offset_in(item.root, host);
			let [w, h] = app.ui.box_size(item.root);
			let [dx, dy] = tabdrag::shift(app, item.root);
			(row.id, Rect::new(x / zoom + dx, y / zoom + dy, w / zoom, h / zoom))
		})
		.collect()
}

/// Whether `layout` draws the active tab as a floating fill (the pill that
/// glides) rather than a tab joined to the panel.
const fn pill_layout(layout: Layout) -> bool {
	matches!(layout, Layout::Float | Layout::Tiles | Layout::Studio)
}

/// The strip's motion after a rebuild from `was` (where the tabs shown
/// before were; `active_was`: the active one), with `leaving` the closed
/// tabs' buttons, still mounted at their last places.
///
/// With some tab staying (tabs opened, closed or moved): the ones that
/// stay slide to their new places, new ones' contents fade in drifting
/// [`ARRIVE_DX`] px leftward, closed ones fade out, and the active fill
/// glides to the active tab on [`PILL_SPRING`]. With none staying (another
/// session's tabs): the old contents fade out, the strip rests empty a
/// beat, and the new contents fade in; the fill is there at once.
fn animate_tabs(
	app: &mut Tern,
	rows: &[TabRow],
	was: &[(u64, Rect)],
	active_was: Option<(u64, Rect)>,
	leaving: &[NodeId],
) {
	let host = app.tabbar.tabs;
	let now = placed(app, rows);
	let swap = !now
		.iter()
		.any(|(id, _)| was.iter().any(|(old, _)| old == id));
	let mut motion = Motion::default();
	let mut span = if swap {
		SWAP_OUT_MS + SWAP_GAP_MS + SWAP_IN_MS
	} else {
		ARRIVE_MS.max(LEAVE_MS)
	};
	let ui = &mut app.ui;
	for (&(id, to), &Item { root, .. }) in now.iter().zip(&app.tabbar.items) {
		if let Some(&(_, from)) = was.iter().find(|(old, _)| *old == id) {
			if let Some((anim, ms)) = flip_spring(ui, root, from, to, TAB_SPRING, Fill::Backwards) {
				motion.anims.push(anim);
				span = span.max(ms);
			}
			continue;
		}
		// A new tab's contents come in; its fill (when active) is the
		// gliding pill's, or there at once.
		let (keys, t) = if swap {
			let mut t = timing(SWAP_IN_MS, TimingFunction::EASE, Fill::Backwards);
			t.delay = SWAP_OUT_MS + SWAP_GAP_MS;
			(fade(0.0, 1.0), t)
		} else {
			let keys = frames([
				Frame::new()
					.set(Property::Transform, translate(ARRIVE_DX, 0.0))
					.set(Property::Opacity, "0"),
				Frame::new().at(0.6).set(Property::Opacity, "1"),
				Frame::new()
					.set(Property::Transform, translate(0.0, 0.0))
					.set(Property::Opacity, "1"),
			]);
			(keys, timing(ARRIVE_MS, OUT, Fill::Backwards))
		};
		for part in ui.children(root).to_vec() {
			motion.anims.push(ui.animate(part, keys.clone(), t));
		}
	}
	for &node in leaving {
		// After the tabs, so the first tab stays the strip's first child.
		ui.append(host, node);
		let ms = if swap { SWAP_OUT_MS } else { LEAVE_MS };
		motion
			.anims
			.push(ui.animate(node, fade(1.0, 0.0), timing(ms, OUT, Fill::Forwards)));
		motion.nodes.push(node);
	}
	let layout = app.session.settings.layout;
	let active = rows
		.iter()
		.zip(&now)
		.find(|(row, _)| row.on)
		.map(|(row, &(_, r))| (row.id, r));
	if let (Some((old, from)), Some((new, to))) = (active_was, active)
		&& !swap
		&& pill_layout(layout)
		&& (old != new || from != to)
	{
		span = span.max(glide(ui, host, layout, &mut motion, from, to));
	}
	motion.timer = Some(ui.after(span, end_motion));
	app.tabbar.motion = Some(motion);
}

/// Glides the active fill from tab box `from` to `to` (strip content
/// coordinates) on [`TAB_SPRING`] as a `.tb-pill` in `host` (`.tb-tabs`),
/// laid out over both places and cropped to the pill on its way, the
/// tabs' own fill hidden meanwhile (`.flying`); records it in `motion`
/// and returns how long it takes (ms).
fn glide(
	ui: &mut stencil_ui::Ui<Tern>,
	host: NodeId,
	layout: Layout,
	motion: &mut Motion,
	from: Rect,
	to: Rect,
) -> f64 {
	let x = from.x.min(to.x);
	let y = from.y.min(to.y);
	let over = Rect::new(
		x,
		y,
		(from.x + from.w).max(to.x + to.w) - x,
		(from.y + from.h).max(to.y + to.h) - y,
	);
	let pill = ui!(ui, host => <span class="tb-pill" aria-hidden="true"/>).root;
	ui.set_style(
		pill,
		InlineStyle::new()
			.with(Property::Left, over.x)
			.with(Property::Top, over.y)
			.with(Property::Width, over.w)
			.with(Property::Height, over.h),
	);
	ui.add_class(host, "flying");
	let radius = if layout == Layout::Studio {
		to.h / 2.0
	} else {
		8.0
	};
	let pin = (Pin::Start, Pin::Start);
	let (anim, ms) =
		reveal_spring(ui, pill, over, (from, to), pin, radius, TAB_SPRING, Fill::Forwards);
	motion.anims.push(anim);
	motion.nodes.push(pill);
	ms
}

/// An opacity fade `from` → `to`.
fn fade(from: f32, to: f32) -> Vec<KeyframeSpec> {
	frames([
		Frame::new().set(Property::Opacity, format!("{from}")),
		Frame::new().set(Property::Opacity, format!("{to}")),
	])
}

/// Ends the strip's motion: the fill hands back to the active tab, closed
/// tabs' last frames go.
pub(super) fn end_motion(app: &mut Tern) {
	let Some(motion) = app.tabbar.motion.take() else {
		return;
	};
	if let Some(timer) = motion.timer {
		app.ui.cancel_timer(timer);
	}
	for anim in motion.anims {
		app.ui.anim_cancel(anim);
	}
	for node in motion.nodes {
		app.ui.remove(node);
	}
	app.ui.remove_class(app.tabbar.tabs, "flying");
}

/// Rebuilds the status line: `~/dir ⎇ main ●1  ✓ 412ms … 1204 lines  128×44`.
fn sync_status(app: &mut Tern, s: &Status) {
	let t = &app.tabbar;
	let (cwd, git, run, lines, size) = (t.cwd, t.git, t.run, t.lines, t.size);
	let ui = &mut app.ui;
	ui.set_text(cwd, &s.cwd);
	ui.set_attr(run, "title", "");
	ui.set_attr(cwd, "title", s.cwd.clone());
	super::place::git(ui, git, s.git.as_ref());
	ui.clear_children(run);
	ui.remove_class(run, "bad");
	ui.remove_class(run, "ok");
	if let Some(line) = &s.running {
		if s.busy {
			StatusDot::new(DotState::Live)
				.title("Running")
				.mount(ui, run);
		}
		ui.append_text(run, line);
		ui.set_attr(run, "title", line.clone());
	} else if let Some((status, took)) = &s.last {
		let (class, text, title) = if *status == 0 {
			("ok", format!("✓ {took}"), format!("Last command finished in {took}"))
		} else {
			(
				"bad",
				format!("✗ {status} · {took}"),
				format!("Last command failed with {status} after {took}"),
			)
		};
		ui.add_class(run, class);
		ui.append_text(run, &text);
		ui.set_attr(run, "title", title);
	}
	ui.set_text(lines, &match s.lines {
		0 => String::new(),
		1 => String::from("1 line"),
		n => format!("{n} lines"),
	});
	let grid = if s.size.0 > 0 {
		format!("{}×{}", s.size.0, s.size.1)
	} else {
		String::new()
	};
	ui.set_text(size, &grid);
	sync_segments(app, &s.plugin);
}

/// Rebuilds the plugins' status segments: `.sl-plugin` spans (with
/// `data-plugin` and `data-tone`), a click running a segment's command.
fn sync_segments(app: &mut Tern, segments: &[crate::plugins::Segment]) {
	let host = app.tabbar.plugin;
	let ui = &mut app.ui;
	ui.clear_children(host);
	for segment in segments {
		let span =
			ui!(ui, host => <span class="sl-plugin" data-plugin={segment.plugin.clone()}/>).root;
		if let Some(tone) = &segment.tone {
			ui.set_attr(span, "data-tone", tone.clone());
		}
		if let Some(icon) = segment
			.icon
			.as_deref()
			.and_then(stencil_surface::icons::named)
		{
			icon.mount(ui, span);
		}
		ui.append_text(span, &segment.text);
		let Some(command) = &segment.command else {
			continue;
		};
		let action = command.parse::<keymap::Action>();
		ui.add_class(span, "on");
		ui.set_attr(span, "role", "button");
		ui.set_attr(span, "title", command.clone());
		let command = command.clone();
		ui.on(span, EventKind::Click, move |app: &mut Tern, _| match action.clone() {
			Ok(action) => super::keys::run(app, action),
			Err(err) => stencil_kit::toast_level(
				&mut app.ui,
				stencil_kit::ToastLevel::Error,
				"A status segment's command is unknown",
				&format!("{command}: {err}"),
			),
		});
	}
}
