//! The sidebar: every session's tabs (`vtabs`, while tabs are vertical),
//! the active tab's panes, the tab filter and the focused pane's card;
//! collapsed, the icon rail.
//!
//! Tab rows show the tab's Deck icon and title, and on the right an unseen
//! alert (bell in pen orange, a finished command in green or red), a live
//! dot while a command runs, else the tab's shortcut. Pane rows focus their
//! pane. The rail's tab buttons are the tabs' decks. Tab rows and rail
//! buttons carry the tabs' numbers too, shown while ⌥ alone is held
//! ([`tabbar::show_numbers`](super::tabbar::show_numbers)). Rows rebuild
//! only when what they show changes.

use stencil_icons::Icon;
use stencil_kit::{DotState, NavGroup, NavGroupHandle, NavRow, StatusDot};
use stencil_ui::{Component, NodeId, ui};

use super::{
	Tern,
	commands::Command,
	deck, panedrag,
	tabbar::{TabRow, hint, meta, number, tab_rows},
	vtabs,
};
use crate::session::{Alert, Pane, duration};

/// One pane row (the active tab's panes).
#[derive(Clone, Debug, PartialEq, Eq)]
struct PaneRow {
	/// Pane id.
	id:    u64,
	/// Label.
	label: String,
	/// Focused.
	on:    bool,
	/// A command runs.
	busy:  bool,
	/// The program exited or failed to start.
	ended: bool,
	/// Grid size.
	size:  (u16, u16),
	/// Unseen alert.
	alert: Option<Alert>,
	/// It floats over another block (listed under it, indented).
	pip:   bool,
	/// A file block's file-type icon (`None`: a shell's terminal).
	file:  Option<Icon>,
}

/// The focused pane's foot: the shell and its state, then the last run and
/// scrollback (the directory is in the crumbs, the size on the pane row).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Card {
	/// Shell name.
	shell:   String,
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
	/// The foot.
	card:  Option<Card>,
}

/// Mounted sidebar refs.
#[derive(Default)]
pub struct Sidebar {
	/// The panes group.
	panes: Option<NavGroupHandle>,
	/// `.tn-foot`.
	card:  NodeId,
	/// The rail's tab buttons host.
	rail:  NodeId,
	/// What was last shown.
	shown: Option<Shown>,
}

/// Mounts the groups, the card and the rail.
pub fn mount(app: &mut Tern) {
	let side = app.regions.sidebar;
	vtabs::mount_list(app, side);
	let panes = NavGroup::<Tern>::default()
		.key("panes")
		.label("Blocks")
		.action((Icon::Split, "Split right", &Command::SplitRight.title()))
		.on_action(|app: &mut Tern| {
			app.session.split(crate::layout::Axis::Row);
			app.render();
		})
		.mount(&mut app.ui, side);
	vtabs::mount_filter(app, side);
	let files = super::files::is_open(app);
	let ui = &mut app.ui;
	let foot = ui!(ui, side => <div class="side-foot"><div ref=card class="tn-foot"/></div>);
	let rail = app.regions.rail;
	let r = ui!(ui, rail =>
		<div class="tn-rail" style="display:contents">
			<button class="icon-btn" title={Command::Sidebar.title()} aria-label="Show sidebar"
				on:click={|app: &mut Tern, _| { app.session.toggle_sidebar(); app.render(); }}><i:sidebar/></button>
			<button class="icon-btn" title={Command::NewTab.title()} aria-label="New tab"
				on:click={|app: &mut Tern, _| { app.session.new_tab(); app.render(); }}><i:plus/></button>
			<button class="icon-btn tn-files-t" title={super::files::toggle_title(files)} aria-label="Files"
				aria-pressed={if files { "true" } else { "false" }}
				on:click={|app: &mut Tern, _| Command::Files.run(app)}><i:files/></button>
			<span class="sep"/>
			<div ref=tabs class="tn-rail-tabs"/>
		</div>
	);
	app.sidebar = Sidebar { panes: Some(panes), card: foot.card, rail: r.tabs, shown: None };
}

/// What the sidebar shows for the session.
fn shown(app: &Tern) -> Shown {
	let s = &app.session;
	let tabs = tab_rows(s);
	let focus = s.focus_id();
	let panes = s
		.tab()
		.map(crate::session::Tab::blocks)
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
			pip:   s.is_pip(p.id),
			file:  p.file().map(|b| b.glyph().icon()),
		})
		.collect();
	let card = s.focused().map(|p| Card {
		shell:   shell_name(s.settings.shell_program()),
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

/// The shell `program`'s name (`zsh`).
fn shell_name(program: &str) -> String {
	program
		.rsplit(['/', '\\'])
		.next()
		.unwrap_or(program)
		.to_owned()
}

/// Syncs rows, the card and the rail.
pub fn sync(app: &mut Tern) {
	let next = shown(app);
	let prev = app.sidebar.shown.take().unwrap_or_default();
	if prev.tabs != next.tabs {
		sync_rail(app, &next.tabs, &prev.tabs);
	}
	if prev.panes != next.panes {
		sync_panes(app, &next.panes);
	}
	if prev.card != next.card {
		sync_card(app, next.card.as_ref());
	}
	app.sidebar.shown = Some(next);
}

/// Rebuilds the rail's tab buttons, one deck each (`before`: the rows
/// shown until now, whose decks the new ones animate from).
fn sync_rail(app: &mut Tern, rows: &[TabRow], before: &[TabRow]) {
	let rail = app.sidebar.rail;
	let ui = &mut app.ui;
	ui.clear_children(rail);
	for (i, row) in rows.iter().enumerate() {
		let keys = hint(i);
		let index = row.index;
		let btn = ui!(ui, rail =>
			<button class="icon-btn" class:on={row.on} aria-label={row.title.clone()} title={format!("{}  {keys}", row.title)}
				on:click={move |app: &mut Tern, _| { app.session.select_tab(index); app.render(); }}/>
		)
		.root;
		let was = before.iter().find(|b| b.index == index).map(|b| &b.deck);
		deck::mount(ui, btn, &row.deck, was);
		number(ui, btn, None, i);
		if row.alert.is_some() {
			ui!(ui, btn => <span class="dot"/>);
		}
		panedrag::attach_tab(ui, btn, index);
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
		let icon = if row.ended {
			Icon::Warn
		} else if row.pip {
			Icon::Pip
		} else {
			row.file.unwrap_or(Icon::Terminal)
		};
		let handle = NavRow::<Tern>::default()
			.icon(icon)
			.label(&row.label)
			.mount(ui, group.items);
		handle.set_on(ui, row.on);
		ui.toggle_class(handle.root, "ended", row.ended);
		ui.toggle_class(handle.root, "tn-pip-row", row.pip);
		let hint = if row.size.0 > 0 {
			format!("{}×{}", row.size.0, row.size.1)
		} else {
			String::new()
		};
		meta(ui, handle.meta, row.alert, row.busy, &hint);
		ui.set_attr(handle.root, "title", row.label.clone());
		ui.on(handle.root, stencil_ui::EventKind::Click, move |app: &mut Tern, _| {
			app.session.focus(id);
			app.render();
		});
	}
}

/// Rebuilds the foot: `zsh · ready`, then `Finished in 1.2s · 840 lines`.
fn sync_card(app: &mut Tern, card: Option<&Card>) {
	let host = app.sidebar.card;
	let ui = &mut app.ui;
	ui.clear_children(host);
	ui.set_style_prop(host, "display", if card.is_some() { "" } else { "none" });
	let Some(c) = card else {
		return;
	};
	let last = match &c.last {
		None => String::from("No commands yet"),
		Some((0, took)) => format!("Finished in {took}"),
		Some((status, took)) => format!("Failed with {status} after {took}"),
	};
	let lines = match c.history {
		0 => String::new(),
		1 => String::from(" · 1 line"),
		n => format!(" · {n} lines"),
	};
	let detail = format!("{last}{lines}");
	let r = ui!(ui, host =>
		<div class="tn-foot-body" style="display:contents">
			<div class="r1"><i:terminal/><span class="nm">{c.shell.clone()}</span><span ref=st class="st"/></div>
			<div class="r2" title={detail}><span ref=last>{last}</span>{lines}</div>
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
