//! The topbar.
//!
//! Sidebar toggle and mark, the tab switcher, the focused pane's directory
//! as crumbs (with the running command), the pane tools (split right, split
//! down, zoom), find and new tab, the ⌘K trigger and the theme.

use stencil_icons::Icon;
use stencil_kit::{DotState, SearchTrigger, StatusDot};
use stencil_ui::{Component, Event, NodeId, ui};

use super::{Tern, commands::Command, menus, palette};
use crate::{
	session::{Pane, Tab, display_path},
	settings::ThemePref,
};

/// Most directory crumbs shown before the middle collapses to `…`.
const CRUMBS_MAX: usize = 4;

/// Mounted topbar refs.
#[derive(Clone, Debug, Default)]
pub struct Topbar {
	/// The tab switcher.
	tab_btn: NodeId,
	/// Tab number disc.
	tab_av: NodeId,
	/// Tab title.
	tab_nm: NodeId,
	/// Open tab count.
	tabs_n: NodeId,
	/// `#crumbs`.
	crumbs: NodeId,
	/// Zoom toggle.
	zoom:   NodeId,
	/// Theme button.
	theme:  NodeId,
	/// What the bar last showed.
	shown:  Option<Crumbs>,
}

/// What the topbar shows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Crumbs {
	/// Active tab number (1-based), its name (empty when the crumbs already
	/// say it) and the tab count.
	tab:     (usize, String, usize),
	/// The focused pane's directory, `~`-abbreviated.
	path:    String,
	/// The focused pane's running command.
	running: Option<String>,
	/// The focused pane is zoomed; the tab has several panes.
	zoom:    (bool, bool),
	/// Theme preference.
	theme:   ThemePref,
}

/// Mounts the topbar controls.
pub fn mount(app: &mut Tern) {
	let top = app.regions.topbar;
	let ui = &mut app.ui;
	let r = ui!(ui, top =>
		<div class="tb-root" style="display:contents">
			<button class="icon-btn side-t" aria-label="Toggle sidebar" title={Command::Sidebar.title()}
				on:click={|app: &mut Tern, _| Command::Sidebar.run(app)}><i:sidebar/></button>
			<span class="logo" title="Tern"><i:tern/></span>
			<span class="slash">"/"</span>
			<button ref=tab_btn class="tb-btn tab-btn" title="Tabs" on:click={tab_menu}>
				<span ref=tab_av class="ws-av"/>
				<span ref=tab_nm class="nm"/>
				<span ref=tabs_n class="tabs-n"/>
				<i:chev/>
			</button>
			<nav ref=crumbs id="crumbs"/>
			<span class="spacer"/>
			<div class="tb-group" role="group" aria-label="Panes">
				<button class="icon-btn" title={Command::SplitRight.title()} aria-label="Split right"
					on:click={|app: &mut Tern, _| Command::SplitRight.run(app)}><i:split/></button>
				<button class="icon-btn" title={Command::SplitDown.title()} aria-label="Split down"
					on:click={|app: &mut Tern, _| Command::SplitDown.run(app)}><i:split-down/></button>
				<button ref=zoom class="icon-btn" title={Command::Zoom.title()} aria-label="Zoom pane"
					on:click={|app: &mut Tern, _| Command::Zoom.run(app)}><i:expand/></button>
			</div>
			<div class="tb-group" role="group" aria-label="Tabs">
				<button class="icon-btn" title={Command::Find.title()} aria-label="Find"
					on:click={|app: &mut Tern, _| Command::Find.run(app)}><i:search/></button>
				<button class="icon-btn" title={Command::NewTab.title()} aria-label="New tab"
					on:click={|app: &mut Tern, _| Command::NewTab.run(app)}><i:plus/></button>
			</div>
			<SearchTrigger label="Run a command…" keys={&["⌃", "⇧", "P"]}
				on:click={|app: &mut Tern, _| palette::open(app)}/>
			<button ref=theme class="icon-btn tb-theme" aria-label="Theme"
				on:click={|app: &mut Tern, _| { app.session.cycle_theme(); app.render(); }}/>
		</div>
	);
	app.topbar = Topbar {
		tab_btn: r.tab_btn,
		tab_av: r.tab_av,
		tab_nm: r.tab_nm,
		tabs_n: r.tabs_n,
		crumbs: r.crumbs,
		zoom: r.zoom,
		theme: r.theme,
		shown: None,
	};
}

/// The tab switcher (popovers about the tab open under it).
pub const fn anchor(app: &Tern) -> NodeId {
	app.topbar.tab_btn
}

/// What the topbar shows for the session.
fn crumbs(app: &Tern) -> Crumbs {
	let s = &app.session;
	let tab = s.tab();
	let pane = s.focused();
	Crumbs {
		tab: (
			if tab.is_some() { s.active + 1 } else { 0 },
			tab.map_or_else(|| String::from("No tabs"), |t| switcher_name(t, pane)),
			s.tabs.len(),
		),
		path: pane.map(|p| display_path(&p.cwd)).unwrap_or_default(),
		running: pane
			.and_then(|p| p.running.as_ref())
			.map(|r| r.line.clone())
			.filter(|l| !l.is_empty()),
		zoom: (tab.is_some_and(|t| t.zoomed), tab.is_some_and(|t| t.root.leaves().len() > 1)),
		theme: s.settings.theme,
	}
}

/// What the tab switcher calls tab `tab`: its name, else the title its
/// focused `pane`'s program set; empty when the tab is only known by its
/// directory or running command, which the crumbs show beside it.
fn switcher_name(tab: &Tab, pane: Option<&Pane>) -> String {
	tab.name
		.clone()
		.or_else(|| pane.and_then(Pane::title).map(str::to_owned))
		.unwrap_or_default()
}

/// Syncs the tab switcher, crumbs and tool states.
pub fn sync(app: &mut Tern) {
	let next = crumbs(app);
	let Some(prev) = app.topbar.shown.replace(next.clone()) else {
		render(app, &next, None);
		return;
	};
	if prev != next {
		render(app, &next, Some(&prev));
	}
}

/// Rebuilds the topbar from `next` (`prev`: what it showed, for arrivals).
fn render(app: &mut Tern, next: &Crumbs, prev: Option<&Crumbs>) {
	let t = app.topbar.clone();
	let ui = &mut app.ui;
	let (number, title, count) = &next.tab;
	ui.set_text(t.tab_av, &if *number > 0 { number.to_string() } else { String::from("–") });
	ui.set_text(t.tab_nm, title);
	ui.set_style_prop(t.tab_nm, "display", if title.is_empty() { "none" } else { "" });
	ui.set_text(t.tabs_n, &count.to_string());
	ui.set_style_prop(t.tabs_n, "display", if *count < 2 { "none" } else { "inline" });
	ui.clear_children(t.crumbs);
	let segments = segments(&next.path);
	let changed = prev.is_none_or(|p| p.path != next.path);
	let last = segments.len().saturating_sub(1);
	for (i, seg) in segments.into_iter().enumerate() {
		ui!(ui, t.crumbs => <span class="sep">"/"</span>);
		let cur = i == last && next.running.is_none();
		let node = ui!(ui, t.crumbs => <span class="seg" class:cur={cur}><span>{seg}</span></span>).root;
		ui.set_attr(node, "title", next.path.clone());
		if changed && i == last {
			ui.add_class(node, "arrive");
		}
	}
	if let Some(line) = &next.running {
		ui!(ui, t.crumbs => <span class="sep">"/"</span>);
		let seg = ui!(ui, t.crumbs => <span class="seg cur run"><span ref=dot/><span class="cmd">{line.clone()}</span></span>);
		StatusDot::new(DotState::Live).title("Running").mount(ui, seg.dot);
		ui.set_attr(seg.root, "title", line.clone());
		if prev.is_none_or(|p| p.running != next.running) {
			ui.add_class(seg.root, "arrive");
		}
	}
	let (zoomed, multi) = next.zoom;
	ui.toggle_class(t.zoom, "on", zoomed);
	ui.set_attr(t.zoom, "disabled", !multi);
	let zoom = if zoomed {
		format!("Restore pane  {}", Command::Zoom.shortcut())
	} else {
		Command::Zoom.title()
	};
	ui.set_attr(t.zoom, "title", zoom);
	ui.clear_children(t.theme);
	let icon = match next.theme {
		ThemePref::System => Icon::Laptop,
		ThemePref::Light => Icon::Sun,
		ThemePref::Dark => Icon::Moon,
	};
	Component::<Tern>::mount(icon, ui, t.theme);
	ui.set_attr(t.theme, "title", format!("Theme: {} (click to change)", next.theme.label()));
}

/// `~/a/b/c/d/e` → `~`, `…`, `d`, `e` past [`CRUMBS_MAX`] segments.
fn segments(path: &str) -> Vec<String> {
	let parts: Vec<&str> = if path == "/" {
		vec!["/"]
	} else {
		path.split('/').filter(|s| !s.is_empty()).collect()
	};
	if parts.len() <= CRUMBS_MAX {
		return parts.into_iter().map(str::to_owned).collect();
	}
	let tail = &parts[parts.len() - (CRUMBS_MAX - 2)..];
	std::iter::once(parts[0])
		.chain(std::iter::once("…"))
		.chain(tail.iter().copied())
		.map(str::to_owned)
		.collect()
}

/// The tab menu: every tab (⌘1…9), then new, rename and close.
fn tab_menu(app: &mut Tern, ev: &mut Event) {
	let r = app.ui.rect(ev.current);
	menus::tab_menu(app, r.x, r.y + r.h + 6.0);
}

#[cfg(test)]
mod tests {
	use super::segments;

	#[test]
	fn long_paths_collapse_in_the_middle() {
		assert_eq!(segments("~"), ["~"]);
		assert_eq!(segments("/"), ["/"]);
		assert_eq!(segments("~/work/stencil"), ["~", "work", "stencil"]);
		assert_eq!(segments("/usr/local/share/man/man1"), ["usr", "…", "man", "man1"]);
	}
}
