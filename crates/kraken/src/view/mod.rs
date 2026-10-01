//! Kraken's views on the Stencil design system.
//!
//! One document ([`Kraken`]) in the kit's inverted-L shell: the topbar
//! ([`topbar`]), the repository dock at the left edge ([`dock`], one mark
//! per open tab) and the sidebar ([`sidebar`]) sit on the page background, the
//! panel holds the commit graph ([`graph`]) with the inspector sheet beside
//! it ([`inspector`]), the diff surface expanded over the graph ([`diff`]),
//! the whole file's code view and Edit in it ([`editor`]), the web panel
//! over both ([`web`]), the terminal drawer under them
//! ([`terminal`]), and, in place of them all, the welcome screen
//! ([`welcome`]) or preferences ([`prefs`]). Overlays:
//! the ⌘K palette ([`palette`]), form dialogs ([`dialog`]), context menus
//! ([`menus`]), the commit peek ([`peek`]) and notifications ([`notes`]).
//! Back / forward through selections and diffs, with its swipe, is
//! [`travel`].
//!
//! State lives in the [`Session`]; handlers call session methods and then
//! [`Kraken::render`], which lets every module sync its DOM from the
//! session (each keeps what it last rendered and rebuilds only what
//! changed).

pub mod avatar;
pub mod dialog;
pub mod diff;
pub mod dock;
pub mod editor;
pub mod fixture;
pub mod fmt;
pub mod graph;
pub mod inspector;
mod keys;
pub mod menus;
pub mod notes;
pub mod palette;
pub mod pathpick;
pub mod peek;
pub mod prefs;
pub mod refdrag;
pub mod shell;
pub mod sidebar;
pub mod terminal;
pub mod topbar;
pub mod travel;
pub mod web;
pub mod welcome;
pub mod window;
pub mod world;

use stencil_kit::Theme;
use stencil_ui::{HasUi, NodeId, Ui};

use crate::{session::Session, settings::ThemePref};

/// The app's stylesheets in cascade order, loaded after every kit rule.
const SHEETS: &[(&str, &str)] = &[
	("shell.css", include_str!("../../styles/shell.css")),
	("graph.css", include_str!("../../styles/graph.css")),
	("inspector.css", include_str!("../../styles/inspector.css")),
	("diff.css", include_str!("../../styles/diff.css")),
	stencil_termview::SHEET,
	("terminal.css", include_str!("../../styles/terminal.css")),
	("overlays.css", include_str!("../../styles/overlays.css")),
	("palette.css", include_str!("../../styles/palette.css")),
	("dialog.css", include_str!("../../styles/dialog.css")),
	("pages.css", include_str!("../../styles/pages.css")),
];

/// Cascade order base for [`SHEETS`]: after every kit rule, so equal
/// specificity wins like a later stylesheet; each sheet gets its own
/// 10 000-line band.
const SHEET_LINE: u32 = 10_000;

/// Where the main panel's regions mount (see [`shell`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Regions {
	/// `#topbar`.
	pub topbar:    NodeId,
	/// `#sidebar`: the ref digest's host.
	pub sidebar:   NodeId,
	/// `#panel`.
	pub panel:     NodeId,
	/// `.k-center`: the graph column (graph, diff surface, terminal).
	pub center:    NodeId,
	/// `.k-graph`: where the graph mounts.
	pub graph:     NodeId,
	/// `.k-surface`: where the diff surface mounts (over the graph).
	pub surface:   NodeId,
	/// `.k-web`: where the web panel mounts (over the graph and the diff
	/// surface).
	pub web:       NodeId,
	/// `.k-drawer`: where the terminal mounts.
	pub drawer:    NodeId,
	/// `.k-inspector`: the right sheet.
	pub inspector: NodeId,
	/// `.k-page`: welcome and preferences, in place of the graph and
	/// inspector.
	pub page:      NodeId,
}

/// The app: its document, the session and every mounted view.
pub struct Kraken {
	/// The document.
	pub ui:        Ui<Self>,
	/// App state.
	pub session:   Session,
	/// The applied theme.
	pub theme:     Theme,
	/// The system appearance is dark (for [`ThemePref::System`]).
	pub dark:      bool,
	/// Mount points.
	pub regions:   Regions,
	/// Topbar refs.
	pub topbar:    topbar::Topbar,
	/// The repository dock.
	pub dock:      dock::DockView,
	/// The sidebar ref digest and its state.
	pub sidebar:   sidebar::Sidebar,
	/// The commit graph.
	pub graph:     graph::Graph,
	/// The inspector sheet.
	pub inspector: inspector::Inspector,
	/// The diff surface.
	pub diff:      diff::Diff,
	/// The whole file's code view and Edit ([`editor`]).
	pub editor:    editor::Editors,
	/// The terminal drawer.
	pub terminal:  terminal::TermView,
	/// The web panel.
	pub web:       web::WebPanel,
	/// The welcome screen.
	pub welcome:   welcome::Welcome,
	/// Preferences.
	pub prefs:     prefs::Prefs,
	/// The ⌘K palette.
	pub palette:   palette::Palette,
	/// The open form dialog.
	pub dialog:    dialog::Dialog,
	/// The open context menu.
	pub menus:     menus::Menus,
	/// The bell list and toasts.
	pub notes:     notes::NotesView,
	/// The open commit peek.
	pub peek:      peek::PeekView,
	/// The back / forward swipe.
	pub travel:    travel::TravelView,
	/// Shell calls to the system (open, reveal).
	pub system:    stencil_window::System,
	/// Avatar images.
	pub avatars:   avatar::Avatars,
	/// A panel grip being dragged.
	pub grip:      Option<shell::Grip>,
	/// A branch or tag being pressed or dragged.
	pub drag:      Option<refdrag::RefDrag>,
	/// A ref drag just ended (swallows the click that follows).
	pub dragged:   bool,
	/// ⌘Q or the window asked to quit.
	pub quit:      bool,
	/// The window has key focus.
	pub focused:   bool,
	/// Progress of the `view` world command being staged.
	pub stage:     world::Stage,
	/// When the timer re-polling for a held synchronized update fires, so one
	/// timer covers every terminal's hold ([`Self::wake_for_sync`]).
	pub sync_wake: Option<std::time::Instant>,
}

impl Kraken {
	/// Boots the document over `session`: design system, stylesheets, the
	/// shell and every view, then the first render.
	pub fn new(session: Session) -> Self {
		let mut ui = Ui::<Self>::new();
		stencil_kit::install(&mut ui);
		// The file views' sheets first: Kraken's own place them.
		for (i, (name, css)) in stencil_editor::SHEETS.iter().chain(SHEETS).enumerate() {
			let errors = ui.add_sheet(name, css, SHEET_LINE * (i as u32 + 1));
			debug_assert!(errors.is_empty(), "{name}: {errors:?}");
		}
		let avatars = avatar::Avatars::new(&session.waker);
		let mut app = Self {
			ui,
			session,
			theme: Theme::Light,
			dark: false,
			regions: Regions::default(),
			topbar: topbar::Topbar::default(),
			dock: dock::DockView::default(),
			sidebar: sidebar::Sidebar::default(),
			graph: graph::Graph::default(),
			inspector: inspector::Inspector::default(),
			diff: diff::Diff::default(),
			editor: editor::Editors::default(),
			terminal: terminal::TermView::default(),
			web: web::WebPanel::default(),
			welcome: welcome::Welcome::default(),
			prefs: prefs::Prefs::default(),
			palette: palette::Palette::default(),
			dialog: dialog::Dialog::default(),
			menus: menus::Menus::default(),
			notes: notes::NotesView::default(),
			peek: peek::PeekView::default(),
			travel: travel::TravelView::default(),
			system: stencil_window::System::default(),
			avatars,
			grip: None,
			drag: None,
			dragged: false,
			quit: false,
			focused: true,
			stage: world::Stage::default(),
			sync_wake: None,
		};
		shell::mount(&mut app);
		app.apply_theme();
		app.render();
		app
	}

	/// Re-renders every view from the session.
	pub fn render(&mut self) {
		self.apply_theme();
		shell::sync(self);
		topbar::sync(self);
		dock::sync(self);
		sidebar::sync(self);
		welcome::sync(self);
		prefs::sync(self);
		graph::sync(self);
		inspector::sync(self);
		diff::sync(self);
		terminal::sync(self);
		palette::sync(self);
		dialog::sync(self);
		notes::sync(self);
		avatar::sync(self);
	}

	/// Applies background results and re-renders when anything changed.
	pub fn poll(&mut self) {
		let changed = self.session.poll();
		let avatars = self.avatars.poll(&mut self.ui);
		if changed || avatars {
			self.render();
		}
		diff::poll(self);
		editor::poll(self);
		self.wake_for_sync();
	}

	/// Schedules a poll for when the earliest held synchronized update times
	/// out: a shell that never ends its block would otherwise freeze the
	/// terminal until some unrelated wake.
	fn wake_for_sync(&mut self) {
		let Some(due) = self.session.sync_deadline() else {
			return;
		};
		let now = std::time::Instant::now();
		if self.sync_wake.is_some_and(|w| w > now && w <= due) {
			return;
		}
		self.sync_wake = Some(due);
		let ms = due.saturating_duration_since(now).as_secs_f64() * 1000.0 + 1.0;
		self.ui.after(ms, |app: &mut Self| app.poll());
	}

	/// The theme the preferences and the system appearance select.
	pub const fn wanted_theme(&self) -> Theme {
		match self.session.settings.theme {
			ThemePref::Light => Theme::Light,
			ThemePref::Dark => Theme::Dark,
			ThemePref::System => {
				if self.dark {
					Theme::Dark
				} else {
					Theme::Light
				}
			},
		}
	}

	/// Sets `data-theme` when the wanted theme changed.
	fn apply_theme(&mut self) {
		let theme = self.wanted_theme();
		if theme != self.theme || stencil_kit::Theme::current(&self.ui) != theme {
			self.theme = theme;
			theme.apply(&mut self.ui);
			graph::theme_changed(self);
		}
	}

	/// Asks the window to close the app (once unsaved edits are saved or
	/// given up: [`editor::quit`]).
	pub fn request_quit(&mut self) {
		if editor::quit(self) {
			self.quit = true;
		}
	}
}

impl HasUi for Kraken {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

#[cfg(test)]
mod tests {
	#[test]
	fn stylesheets_parse() {
		for (name, css) in super::SHEETS {
			let (_, errors) = stencil_ui::css::parse_stylesheet(css, name, 0);
			assert!(errors.is_empty(), "{name}: {errors:?}");
		}
	}
}
