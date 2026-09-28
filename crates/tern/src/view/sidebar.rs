//! The sidebar: tabs, the active tab's panes and the focused pane's card;
//! collapsed, the icon rail.
//!
//! Tab rows show the tab's title, a split icon when it holds several panes,
//! and on the right an unseen alert (bell in pen orange, a finished command
//! in green or red), a live dot while a command runs, else the tab's ⌘
//! number. Pane rows focus their pane. Rows rebuild only when what they show
//! changes.

use stencil_icons::Icon;
use stencil_kit::{DotState, NavGroup, NavGroupHandle, NavRow, StatusDot};
use stencil_ui::{Component, Event, NodeId, PointerButton, ui};

use super::{Tern, commands::Command, menus};
use crate::session::{Alert, Pane, display_path, duration};

/// One tab row.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TabRow {
	/// Title.
	title: String,
	/// Pane count.
	panes: usize,
	/// Active.
	on:    bool,
	/// A command runs in one of its panes.
	busy:  bool,
	/// An unseen alert.
	alert: Option<Alert>,
}

/// One pane row (the active tab's panes).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneRow {
	/// Pane id.
	id:     u64,
	/// Label.
	label:  String,
	/// Focused.
	on:     bool,
	/// A command runs.
	busy:   bool,
	/// The program exited or failed to start.
	ended:  bool,
	/// Grid size.
	size:   (u16, u16),
	/// Unseen alert.
	alert:  Option<Alert>,
}

/// The focused pane's side-card.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
	/// Shell name.
	shell:   String,
	/// Directory.
	cwd:     String,
	/// Grid size.
	size:    (u16, u16),
	/// Running command.
	running: Option<String>,
	/// Last command: status and duration.
	last:    Option<(i32, String)>,
	/// Scrollback lines.
	history: usize,
	/// The program exited with this status.
	exited:  Option<i32>,
}

/// What the sidebar shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Shown {
	/// Tab rows.
	tabs:  Vec<TabRow>,
	/// Pane rows.
	panes: Vec<PaneRow>,
	/// The side-card.
	card:  Option<Card>,
}

/// Mounted sidebar refs.
#[derive(Default)]
pub struct Sidebar {
	/// The tabs group.
	tabs:  Option<NavGroupHandle>,
	/// The panes group.
	panes: Option<NavGroupHandle>,
	/// `.side-card`.
	card:  NodeId,
	/// The rail's tab buttons host.
	rail:  NodeId,
	/// What was last shown.
	shown: Option<Shown>,
}

/// Mounts the groups, the card and the rail.
pub fn mount(app: &mut Tern) {
	let side = app.regions.sidebar;
	let tabs = NavGroup::<Tern>::default()
		.key("tabs")
		.label("Tabs")
		.action((Icon::Plus, "New tab", &Command::NewTab.title()))
		.on_action(|app: &mut Tern| {
			app.session.new_tab();
			app.render();
		})
		.mount(&mut app.ui, side);
	let panes = NavGroup::<Tern>::default()
		.key("panes")
		.label("Panes")
		.action((Icon::Split, "Split right", &Command::SplitRight.title()))
		.on_action(|app: &mut Tern| {
			app.session.split(crate::layout::Axis::Row);
			app.render();
		})
		.mount(&mut app.ui, side);
	let ui = &mut app.ui;
	let foot = ui!(ui, side => <div class="side-foot"><div ref=card class="side-card"/></div>);
	let rail = app.regions.rail;
	let r = ui!(ui, rail =>
		<div class="tn-rail" style="display:contents">
			<button class="icon-btn" title={Command::Sidebar.title()} aria-label="Show sidebar"
				on:click={|app: &mut Tern, _| { app.session.toggle_sidebar(); app.render(); }}><i:sidebar/></button>
			<button class="icon-btn" title={Command::NewTab.title()} aria-label="New tab"
				on:click={|app: &mut Tern, _| { app.session.new_tab(); app.render(); }}><i:plus/></button>
			<span class="sep"/>
			<div ref=tabs class="tn-rail-tabs"/>
		</div>
	);
	app.sidebar = Sidebar {
		tabs: Some(tabs),
		panes: Some(panes),
		card: foot.card,
		rail: r.tabs,
		shown: None,
	};
}

/// What the sidebar shows for the session.
fn shown(app: &Tern) -> Shown {
	let s = &app.session;
	let tabs = s
		.tabs
		.iter()
		.enumerate()
		.map(|(i, t)| TabRow {
			title: s.tab_title(t),
			panes: t.root.leaves().len(),
			on:    i == s.active,
			busy:  s.tab_busy(t),
			alert: s.tab_alert(t),
		})
		.collect();
	let focus = s.focus_id();
	let panes = s
		.tab()
		.map(|t| t.root.leaves())
		.unwrap_or_default()
		.into_iter()
		.filter_map(|id| s.pane(id))
		.map(|p| PaneRow {
			id:    p.id,
			label: p.label(),
			on:    focus == Some(p.id),
			busy:  p.running.is_some(),
			ended: !p.alive(),
			size:  size(p),
			alert: p.alert,
		})
		.collect();
	let card = s.focused().map(|p| Card {
		shell:   shell_name(),
		cwd:     display_path(&p.cwd),
		size:    size(p),
		running: p.running.as_ref().map(|r| r.line.clone()),
		last:    p.last.as_ref().map(|l| (l.status, duration(l.took))),
		history: p.term.as_ref().map_or(0, |t| t.screen().history_len()),
		exited:  p.exited,
	});
	Shown { tabs, panes, card }
}

/// A pane's grid size.
fn size(p: &Pane) -> (u16, u16) {
	p.term
		.as_ref()
		.map_or((0, 0), |t| (t.screen().cols(), t.screen().rows()))
}

/// The panes' shell name (`zsh`).
fn shell_name() -> String {
	let (program, _) = crate::profile::SHELL;
	program.rsplit(['/', '\\']).next().unwrap_or(program).to_owned()
}

/// Syncs rows, the card and the rail.
pub fn sync(app: &mut Tern) {
	let next = shown(app);
	let prev = app.sidebar.shown.take().unwrap_or_default();
	if prev.tabs != next.tabs {
		sync_tabs(app, &next.tabs, prev.tabs.len());
	}
	if prev.panes != next.panes {
		sync_panes(app, &next.panes);
	}
	if prev.card != next.card {
		sync_card(app, next.card.as_ref());
	}
	app.sidebar.shown = Some(next);
}

/// The trailing meta of a row: alert, live dot or `hint`.
fn meta(ui: &mut stencil_ui::Ui<Tern>, host: NodeId, alert: Option<Alert>, busy: bool, hint: &str) {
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
			ui.append_text(host, hint);
		},
	}
}

/// Rebuilds the tab rows and the rail's tab buttons (`before`: rows shown
/// until now, for the arrival animation).
fn sync_tabs(app: &mut Tern, rows: &[TabRow], before: usize) {
	let Some(group) = app.sidebar.tabs else {
		return;
	};
	let rail = app.sidebar.rail;
	let ui = &mut app.ui;
	group.set_count(ui, rows.len());
	ui.clear_children(group.items);
	ui.clear_children(rail);
	for (i, row) in rows.iter().enumerate() {
		let icon = if row.panes > 1 { Icon::Split } else { Icon::Terminal };
		let hint = match i {
			0..9 => format!("⌃⇧{}", i + 1),
			9 => String::from("⌃⇧0"),
			_ => String::new(),
		};
		let handle = NavRow::<Tern>::default()
			.icon(icon)
			.label(&row.title)
			.mount(ui, group.items);
		handle.set_on(ui, row.on);
		meta(ui, handle.meta, row.alert, row.busy, &hint);
		if before > 0 && i >= before {
			handle.arrive(ui);
		}
		ui.set_attr(handle.root, "title", row.title.clone());
		ui.on(handle.root, stencil_ui::EventKind::PointerDown, move |app: &mut Tern, ev: &mut Event| {
			tab_press(app, i, ev);
		});
		let btn = ui!(ui, rail =>
			<button class="icon-btn" class:on={row.on} aria-label={row.title.clone()} title={format!("{}  {hint}", row.title)}
				on:click={move |app: &mut Tern, _| { app.session.select_tab(i); app.render(); }}>{icon}</button>
		)
		.root;
		if row.panes > 1 {
			ui!(ui, btn => <span class="n">{row.panes.to_string()}</span>);
		}
		if row.alert.is_some() {
			ui!(ui, btn => <span class="dot"/>);
		}
	}
}

/// A press on tab row `index`: activates it; the secondary button opens
/// its menu.
fn tab_press(app: &mut Tern, index: usize, ev: &Event) {
	app.session.select_tab(index);
	app.render();
	if ev.button == PointerButton::Secondary || (cfg!(target_os = "macos") && ev.mods.ctrl) {
		menus::tab_menu(app, ev.x, ev.y);
	}
}

/// Rebuilds the pane rows.
fn sync_panes(app: &mut Tern, rows: &[PaneRow]) {
	let Some(group) = app.sidebar.panes else {
		return;
	};
	let ui = &mut app.ui;
	group.set_count(ui, rows.len());
	ui.clear_children(group.items);
	for row in rows {
		let id = row.id;
		let icon = if row.ended { Icon::Warn } else { Icon::Terminal };
		let handle = NavRow::<Tern>::default().icon(icon).label(&row.label).mount(ui, group.items);
		handle.set_on(ui, row.on);
		ui.toggle_class(handle.root, "ended", row.ended);
		let hint = if row.size.0 > 0 { format!("{}×{}", row.size.0, row.size.1) } else { String::new() };
		meta(ui, handle.meta, row.alert, row.busy, &hint);
		ui.set_attr(handle.root, "title", row.label.clone());
		ui.on(handle.root, stencil_ui::EventKind::Click, move |app: &mut Tern, _| {
			app.session.focus(id);
			app.render();
		});
	}
}

/// Rebuilds the side-card.
fn sync_card(app: &mut Tern, card: Option<&Card>) {
	let host = app.sidebar.card;
	let ui = &mut app.ui;
	ui.clear_children(host);
	ui.set_style_prop(host, "display", if card.is_some() { "" } else { "none" });
	let Some(c) = card else {
		return;
	};
	let last = c.last.as_ref().map_or_else(|| String::from("—"), |(status, took)| format!("exit {status} · {took}"));
	let size = if c.size.0 > 0 { format!("{} × {}", c.size.0, c.size.1) } else { String::from("—") };
	let r = ui!(ui, host =>
		<div class="sc-body" style="display:contents">
			<div class="sc-title"><i:terminal/><span class="nm">{c.shell.clone()}</span><span ref=st class="st"/></div>
			<dl class="sc-grid">
				<dt>"Directory"</dt><dd title={c.cwd.clone()}>{c.cwd.clone()}</dd>
				<dt>"Size"</dt><dd>{size}</dd>
				<dt>"Last run"</dt><dd ref=last>{last}</dd>
				<dt>"Scrollback"</dt><dd>{format!("{} lines", c.history)}</dd>
			</dl>
		</div>
	);
	if c.last.as_ref().is_some_and(|(s, _)| *s != 0) {
		ui.add_class(r.last, "bad");
	}
	if let Some(status) = c.exited {
		ui!(ui, r.st => <span class="tn-exit">{format!("exited {status}")}</span>);
	} else if let Some(line) = &c.running {
		StatusDot::new(DotState::Live).mount(ui, r.st);
		ui.append_text(r.st, "running");
		ui.set_attr(r.st, "title", line.clone());
	} else {
		StatusDot::new(DotState::Done).mount(ui, r.st);
		ui.append_text(r.st, "ready");
	}
}
