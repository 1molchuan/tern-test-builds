//! The session button: the current session's name first in the tab bar.
//! The only session's leaves a strip of tabs to the tabs; a vertical
//! column keeps it as its head's title.
//!
//! A press opens the palette's Sessions scope, the session switcher (⌃⌘K); a
//! pane dropped on it breaks out into a new tab of the session.

use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};

use super::{Tern, commands::Command, palette, panedrag, tabbar};

/// The mounted session button.
#[derive(Clone, Debug, Default)]
pub struct Sessions {
	/// The tab bar button.
	bar:   NodeId,
	/// Its name.
	label: NodeId,
	/// Name, tab count and whether it was [`hidden`], last shown.
	shown: Option<(String, usize, bool)>,
}

/// Mounts the button (after the tab bar).
pub fn mount(app: &mut Tern) {
	let title = Command::SwitchSession.title();
	let open = |app: &mut Tern, _: &mut stencil_ui::Event| {
		palette::open_scope(app, palette::Scope::Sessions);
	};
	let tabs = tabbar::tabs_host(app);
	let ui = &mut app.ui;
	let bar = ui!(ui, tabs =>
		<button class="tn-session-tab" title={title} aria-label={stencil_i18n::tr!("core.sessions.switch_session")} aria-haspopup="dialog"
			on:click={open}>
			<i:stack/>
			<span ref=label class="nm"/>
		</button>
	);
	// Before the first tab.
	if let Some(parent) = ui.parent(tabs) {
		ui.insert_before(parent, bar.root, Some(tabs));
	}
	panedrag::attach_space(ui, bar.root, None);
	app.sessions = Sessions { bar: bar.root, label: bar.label, shown: None };
}

/// Shows the current session's name and tab count, or hides the button
/// ([`hidden`]).
pub fn sync(app: &mut Tern) {
	let s = &app.session;
	let next = (s.current_space().name.clone(), s.space_tabs(s.space).len(), hidden(app));
	if app.sessions.shown.as_ref() == Some(&next) {
		return;
	}
	let b = app.sessions.clone();
	let ui = &mut app.ui;
	let name = &next.0;
	ui.set_attr(b.bar, "hidden", next.2);
	ui.set_text(b.label, name);
	ui.set_attr(b.bar, "title", format!("{name} · {}", Command::SwitchSession.title()));
	app.sessions.shown = Some(next);
}

/// The tab bar session button (the host button mounts before it).
pub(super) const fn bar(app: &Tern) -> NodeId {
	app.sessions.bar
}

/// Where the session switcher's popovers open: the button, else (while
/// [`hidden`]) the active tab.
pub fn anchor(app: &Tern) -> NodeId {
	if hidden(app) {
		tabbar::anchor(app)
	} else {
		app.sessions.bar
	}
}

/// Whether the button stays out of a strip of tabs: the window holds one
/// session, whose button would only stand where a press means a tab.
/// Switching and creating sessions stay on ⌃⌘K and the palette.
fn hidden(app: &Tern) -> bool {
	app.session.spaces.len() == 1 && !super::vtabs::vertical(app)
}
