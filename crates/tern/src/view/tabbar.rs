//! The tabs of every layout, and the tab bar and status line of the layouts
//! without the classic shell (see [`Layout`]).
//!
//! [`tab_rows`] is what a tab shows anywhere (the sidebar's rows too):
//! title, the focused pane's directory, pane count, an unseen alert or a
//! live dot, else the tab's shortcut ([`meta`]). One `#tabbar` serves the
//! edge, strip, rail, float and tiles layouts: its tabs, a new-tab button
//! and the pane tools, which `layouts.css` places and styles per layout
//! (`html.lay-*`) and hides where a layout leaves them out. `#statusline`
//! (strip) holds the focused pane's directory, last run, scrollback and
//! size. Both rebuild only when what they show changes; under the classic
//! layout they are hidden and skip syncing.
//!
//! In the float layout the tab pill fades while you type into a grid
//! ([`typed`]) and returns when the pointer moves.

use stencil_icons::Icon;
use stencil_kit::{DotState, Kbds, StatusDot};
use stencil_ui::{Component, Event, EventKind, NodeId, PointerButton, ui};

use super::{Tern, commands::Command, menus, palette, topbar};
use crate::{
	session::{Alert, Session, display_path, duration},
	settings::Layout,
};

/// One tab, as the sidebar and the tab bar show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabRow {
	/// Title.
	pub title: String,
	/// The focused pane's directory, and the pane count when split.
	pub sub:   String,
	/// Pane count.
	pub panes: usize,
	/// Active.
	pub on:    bool,
	/// A command runs in one of its panes.
	pub busy:  bool,
	/// An unseen alert.
	pub alert: Option<Alert>,
}

/// What the status line shows about the focused pane.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Status {
	/// Working directory, `~`-abbreviated.
	cwd:     String,
	/// The running command.
	running: Option<String>,
	/// The last command: status and duration.
	last:    Option<(i32, String)>,
	/// Scrollback lines.
	lines:   usize,
	/// Grid size.
	size:    (u16, u16),
}

/// Mounted tab bar and status line refs.
#[derive(Default)]
pub struct Tabbar {
	/// `.tb-tabs`.
	tabs:   NodeId,
	/// The tab buttons, in tab order.
	items:  Vec<NodeId>,
	/// `#statusline` directory.
	cwd:    NodeId,
	/// `#statusline` run state.
	run:    NodeId,
	/// `#statusline` scrollback lines.
	lines:  NodeId,
	/// `#statusline` grid size.
	size:   NodeId,
	/// Tabs last shown.
	shown:  Option<Vec<TabRow>>,
	/// Status last shown.
	status: Option<Status>,
	/// `html.tn-typing` is set (float: the pill is hidden).
	typing: bool,
}

/// Every tab's row.
pub fn tab_rows(s: &Session) -> Vec<TabRow> {
	s.tabs
		.iter()
		.enumerate()
		.map(|(i, t)| {
			let panes = t.root.leaves().len();
			let cwd = s.pane(t.focus).map(|p| display_path(&p.cwd)).unwrap_or_default();
			TabRow {
				title: s.tab_title(t),
				sub: if panes > 1 { format!("{cwd} · {panes} panes") } else { cwd },
				panes,
				on: i == s.active,
				busy: s.tab_busy(t),
				alert: s.tab_alert(t),
			}
		})
		.collect()
}

/// Tab `index`'s shortcut (`⌃⇧1` … `⌃⇧0`; none past ten).
pub fn hint(index: usize) -> String {
	match index {
		0..9 => format!("⌃⇧{}", index + 1),
		9 => String::from("⌃⇧0"),
		_ => String::new(),
	}
}

/// Fills a tab's trailing meta: its alert, a live dot, else `hint`.
pub fn meta(ui: &mut stencil_ui::Ui<Tern>, host: NodeId, alert: Option<Alert>, busy: bool, hint: &str) {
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
		None if busy => {
			StatusDot::new(DotState::Live).title("Running").mount(ui, host);
		},
		None => {
			ui!(ui, host => <span class="hint">{hint.to_owned()}</span>);
		},
	}
}

/// A press on tab `index`: activates it; the secondary button opens its
/// menu.
pub fn tab_press(app: &mut Tern, index: usize, ev: &Event) {
	app.session.select_tab(index);
	app.render();
	if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
		menus::tab_menu(app, ev.x, ev.y);
	}
}

/// Where popovers about the active tab open: the classic switcher, else
/// the active tab.
pub fn anchor(app: &Tern) -> NodeId {
	if app.session.settings.layout == Layout::Classic {
		return topbar::anchor(app);
	}
	app.tabbar.items.get(app.session.active).copied().unwrap_or(app.tabbar.tabs)
}

/// The traffic lights' centre line, as the height the platform centres them
/// in: each layout's top bar (the rail: above its first tab; strip: the
/// tabs' middle, which sit low in the bar).
pub const fn titlebar_height(layout: Layout) -> f64 {
	match layout {
		Layout::Classic => 56.0,
		Layout::Edge => 40.0,
		Layout::Strip => 58.0,
		Layout::Rail => 48.0,
		Layout::Float => 44.0,
		Layout::Tiles => 46.0,
	}
}

/// Mounts the tab bar and the status line (hidden until a layout shows
/// them).
pub fn mount(app: &mut Tern) {
	let body = app.ui.body();
	let ui = &mut app.ui;
	let r = ui!(ui, body =>
		<nav id="tabbar" aria-label="Tabs">
			<div class="tb-in">
				<div ref=tabs class="tb-tabs" role="tablist" aria-label="Tabs"/>
				<button class="icon-btn tb-add" title={Command::NewTab.title()} aria-label="New tab"
					on:click={|app: &mut Tern, _| Command::NewTab.run(app)}>
					<i:plus/><span class="lbl">"New tab"</span><Kbds keys={Command::NewTab.keys()}/>
				</button>
				<span class="tb-sp"/>
				<div class="tb-tools" role="group" aria-label="Panes">
					<button class="icon-btn" title={Command::SplitRight.title()} aria-label="Split right"
						on:click={|app: &mut Tern, _| Command::SplitRight.run(app)}><i:split/></button>
					<button class="icon-btn" title={Command::SplitDown.title()} aria-label="Split down"
						on:click={|app: &mut Tern, _| Command::SplitDown.run(app)}><i:split-down/></button>
					<button class="icon-btn" title={Command::Find.title()} aria-label="Find"
						on:click={|app: &mut Tern, _| Command::Find.run(app)}><i:search/></button>
					<button class="icon-btn tb-cmdk" title="Run a command…  ⌃⇧P" aria-label="Run a command"
						on:click={|app: &mut Tern, _| palette::open(app)}><i:slash/></button>
				</div>
			</div>
		</nav>
	);
	let s = ui!(ui, body =>
		<footer id="statusline" aria-label="Focused pane">
			<span ref=cwd class="sl-cwd"/>
			<span ref=run class="sl-run"/>
			<span class="tb-sp"/>
			<span ref=lines class="sl-n" title="Scrollback"/>
			<span ref=size class="sl-n" title="Columns × rows"/>
		</footer>
	);
	ui.on(body, EventKind::PointerMove, |app: &mut Tern, _| set_typing(app, false));
	app.tabbar = Tabbar {
		tabs: r.tabs,
		cwd: s.cwd,
		run: s.run,
		lines: s.lines,
		size: s.size,
		..Tabbar::default()
	};
}

/// Syncs the tabs and the status line (not under the classic layout, which
/// hides them).
pub fn sync(app: &mut Tern) {
	if app.session.settings.layout == Layout::Classic {
		return;
	}
	let rows = tab_rows(&app.session);
	if app.tabbar.shown.as_ref() != Some(&rows) {
		sync_tabs(app, &rows);
		app.tabbar.shown = Some(rows);
	}
	let status = status(&app.session);
	if app.tabbar.status.as_ref() != Some(&status) {
		sync_status(app, &status);
		app.tabbar.status = Some(status);
	}
}

/// The user typed into a grid: under the float layout the pill fades.
pub fn typed(app: &mut Tern) {
	if app.session.settings.layout == Layout::Float {
		set_typing(app, true);
	}
}

/// Sets `html.tn-typing` when it changes.
fn set_typing(app: &mut Tern, on: bool) {
	if app.tabbar.typing != on {
		app.tabbar.typing = on;
		let html = app.ui.root();
		app.ui.toggle_class(html, "tn-typing", on);
	}
}

/// The focused pane's status.
fn status(s: &Session) -> Status {
	s.focused().map_or_else(Status::default, |p| Status {
		cwd:     display_path(&p.cwd),
		running: p.running.as_ref().map(|r| r.line.clone()).filter(|l| !l.is_empty()),
		last:    p.last.as_ref().map(|l| (l.status, duration(l.took))),
		lines:   p.term.as_ref().map_or(0, |t| t.screen().history_len()),
		size:    p.term.as_ref().map_or((0, 0), |t| (t.screen().cols(), t.screen().rows())),
	})
}

/// Rebuilds the tab buttons.
fn sync_tabs(app: &mut Tern, rows: &[TabRow]) {
	let host = app.tabbar.tabs;
	let ui = &mut app.ui;
	ui.clear_children(host);
	app.tabbar.items.clear();
	for (i, row) in rows.iter().enumerate() {
		let icon = if row.panes > 1 { Icon::Split } else { Icon::Terminal };
		let keys = hint(i);
		let title = if keys.is_empty() { row.title.clone() } else { format!("{}  {keys}", row.title) };
		let r = ui!(ui, host =>
			<button class="tt" class:on={row.on} role="tab" aria-selected={if row.on { "true" } else { "false" }}
				aria-label={row.title.clone()} title={title}
				on:click={move |app: &mut Tern, _| { app.session.select_tab(i); app.render(); }}>
				{icon}
				<span class="tx"><span class="nm">{row.title.clone()}</span><span class="sub">{row.sub.clone()}</span></span>
				<span ref=mk class="mk"/>
			</button>
		);
		meta(ui, r.mk, row.alert, row.busy, &keys);
		ui.on(r.root, EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
				tab_press(app, i, ev);
			}
		});
		app.tabbar.items.push(r.root);
	}
}

/// Rebuilds the status line: `~/dir  ✓ 412ms … 1204 lines  128×44`.
fn sync_status(app: &mut Tern, s: &Status) {
	let t = &app.tabbar;
	let (cwd, run, lines, size) = (t.cwd, t.run, t.lines, t.size);
	let ui = &mut app.ui;
	ui.set_text(cwd, &s.cwd);
	ui.set_attr(cwd, "title", s.cwd.clone());
	ui.clear_children(run);
	ui.remove_class(run, "bad");
	ui.remove_class(run, "ok");
	if let Some(line) = &s.running {
		StatusDot::new(DotState::Live).title("Running").mount(ui, run);
		ui.append_text(run, line);
		ui.set_attr(run, "title", line.clone());
	} else if let Some((status, took)) = &s.last {
		let (class, text, title) = if *status == 0 {
			("ok", format!("✓ {took}"), format!("Last command finished in {took}"))
		} else {
			("bad", format!("✗ {status} · {took}"), format!("Last command failed with {status} after {took}"))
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
	let grid = if s.size.0 > 0 { format!("{}×{}", s.size.0, s.size.1) } else { String::new() };
	ui.set_text(size, &grid);
}
