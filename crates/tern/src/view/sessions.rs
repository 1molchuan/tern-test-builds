//! The session button: the current session's name (initials disc on its
//! own gradient, name, tab count) before the tab switcher in the classic
//! topbar and first in the tab bar of the other layouts. A press opens the
//! palette's Sessions scope, the session switcher (⌃⌘K).

use stencil_ui::{NodeId, ui};

use super::{Tern, commands::Command, palette, tabbar, topbar};

/// Mounted session buttons.
#[derive(Clone, Debug, Default)]
pub struct Sessions {
	/// The topbar button.
	top:   NodeId,
	/// Its initials disc.
	av:    NodeId,
	/// Its name.
	name:  NodeId,
	/// Its tab count.
	count: NodeId,
	/// The tab bar button.
	bar:   NodeId,
	/// The tab bar button's name.
	label: NodeId,
	/// Name and tab count last shown.
	shown: Option<(String, usize)>,
}

/// Mounts both buttons (after the topbar and tab bar).
pub fn mount(app: &mut Tern) {
	let title = Command::SwitchSession.title();
	let open = |app: &mut Tern, _: &mut stencil_ui::Event| {
		palette::open_scope(app, palette::Scope::Sessions)
	};
	let switcher = topbar::anchor(app);
	let tabs = tabbar::tabs_host(app);
	let ui = &mut app.ui;
	let top = ui!(ui, switcher =>
		<button class="tb-btn tn-session" title={title.clone()} aria-label="Switch session" aria-haspopup="dialog"
			on:click={open}>
			<span ref=av class="ws-av tn-session-av" aria-hidden="true"/>
			<span ref=name class="nm"/>
			<span ref=count class="tabs-n"/>
			<i:chev/>
		</button>
	);
	let bar = ui!(ui, tabs =>
		<button class="tn-session-tab" title={title} aria-label="Switch session" aria-haspopup="dialog"
			on:click={open}>
			<i:stack/>
			<span ref=label class="nm"/>
		</button>
	);
	// Before the tab switcher, and before the first tab.
	if let Some(parent) = ui.parent(switcher) {
		ui.insert_before(parent, top.root, Some(switcher));
	}
	if let Some(parent) = ui.parent(tabs) {
		ui.insert_before(parent, bar.root, Some(tabs));
	}
	app.sessions = Sessions {
		top:   top.root,
		av:    top.av,
		name:  top.name,
		count: top.count,
		bar:   bar.root,
		label: bar.label,
		shown: None,
	};
}

/// Shows the current session's name and tab count.
pub fn sync(app: &mut Tern) {
	let s = &app.session;
	let next = (s.current_space().name.clone(), s.space_tabs(s.space).len());
	if app.sessions.shown.as_ref() == Some(&next) {
		return;
	}
	let b = app.sessions.clone();
	let ui = &mut app.ui;
	let (name, tabs) = &next;
	ui.set_text(b.av, &stencil_kit::initials(name));
	ui.set_style_prop(b.av, "background", &stencil_kit::avatar_background(name));
	ui.set_text(b.name, name);
	ui.set_text(b.count, &tabs.to_string());
	ui.set_attr(
		b.count,
		"title",
		if *tabs == 1 {
			String::from("1 tab")
		} else {
			format!("{tabs} tabs")
		},
	);
	ui.set_text(b.label, name);
	let title = format!("{name} · {}", Command::SwitchSession.title());
	ui.set_attr(b.top, "title", title.clone());
	ui.set_attr(b.bar, "title", title);
	app.sessions.shown = Some(next);
}

/// The topbar session button (the host button mounts before it).
pub(super) const fn top(app: &Tern) -> NodeId {
	app.sessions.top
}

/// The tab bar session button (the host button mounts before it).
pub(super) const fn bar(app: &Tern) -> NodeId {
	app.sessions.bar
}

/// Where the session switcher's popovers open: the visible button.
pub fn anchor(app: &Tern) -> NodeId {
	if tabbar::shows(app) {
		app.sessions.bar
	} else {
		app.sessions.top
	}
}
