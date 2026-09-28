//! Tern's views on the Stencil design system.
//!
//! One document ([`Tern`]) whose chrome follows the layout setting
//! ([`Layout`](crate::settings::Layout), `html.lay-*`). The classic layout
//! is the kit's inverted-L shell: the topbar ([`topbar`]: tab switcher, the
//! focused pane's directory as crumbs, split and zoom tools, ⌘K) and
//! sidebar ([`sidebar`]: tabs, the active tab's panes, the focused pane's
//! foot; the icon rail when collapsed) on the page. The others (edge,
//! strip, rail, float, tiles) hide both for the tab bar and status line
//! ([`tabbar`]). The panel holds the active tab's panes ([`stage`]: one
//! `stencil_termview::Grid` per pane, dividers, exit and error cards, the
//! empty state). Overlays: the ⌘K palette ([`palette`]), the find bar
//! ([`find`]), the rename field and context menus ([`menus`]).
//!
//! State lives in the [`Session`]; handlers call session methods and then
//! [`Tern::render`], which lets every module sync its DOM from the session
//! (each keeps what it last rendered and rebuilds only what changed).

pub mod commands;
pub mod find;
mod keys;
pub mod menus;
pub mod palette;
pub mod shell;
pub mod sidebar;
pub mod stage;
pub mod tabbar;
pub mod topbar;
pub mod window;
pub mod world;

use stencil_kit::Theme;
use stencil_termview::{GridMut, TermHost};
use stencil_ui::{HasUi, NodeId, Ui};

use crate::{
	session::Session,
	settings::{Layout, ThemePref},
};

/// The app's stylesheets in cascade order, loaded after every kit rule.
const SHEETS: &[(&str, &str)] = &[
	stencil_termview::SHEET,
	("shell.css", include_str!("../../styles/shell.css")),
	("stage.css", include_str!("../../styles/stage.css")),
	("overlays.css", include_str!("../../styles/overlays.css")),
	("layouts.css", include_str!("../../styles/layouts.css")),
];

/// Cascade order base for [`SHEETS`]: after every kit rule; each sheet gets
/// its own 10 000-line band.
const SHEET_LINE: u32 = 10_000;

/// Where the regions mount (see [`shell`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Regions {
	/// `#topbar`.
	pub topbar:  NodeId,
	/// `#sidebar`.
	pub sidebar: NodeId,
	/// `#rail`, the collapsed sidebar.
	pub rail:    NodeId,
	/// `#panel`.
	pub panel:   NodeId,
}

/// The app: its document, the session and every mounted view.
pub struct Tern {
	/// The document.
	pub ui:      Ui<Self>,
	/// App state.
	pub session: Session,
	/// The applied theme.
	pub theme:   Theme,
	/// The system appearance is dark (for [`ThemePref::System`]).
	pub dark:    bool,
	/// Mount points.
	pub regions: Regions,
	/// Topbar refs.
	pub topbar:  topbar::Topbar,
	/// Sidebar refs.
	pub sidebar: sidebar::Sidebar,
	/// Tab bar and status line refs.
	pub tabbar:  tabbar::Tabbar,
	/// The layout the window's traffic lights were last placed for.
	pub lights:  Option<Layout>,
	/// The panes.
	pub stage:   stage::Stage,
	/// The ⌘K palette.
	pub palette: palette::Palette,
	/// The find bar.
	pub find:    find::Find,
	/// The open context menu or rename field.
	pub menus:   menus::Menus,
	/// ⌘Q or the window asked to quit.
	pub quit:    bool,
	/// The running world command's real-time state.
	pub script:  world::Script,
	/// A clipboard paste waits for the host ([`Doc::sync`](stencil_window::Doc::sync)).
	pub paste:   bool,
	/// Shell calls to the system (open files and links).
	pub system:  stencil_window::System,
}

impl Tern {
	/// Boots the document over `session`: design system, stylesheets, the
	/// shell and every view, then the first render.
	pub fn new(session: Session) -> Self {
		let mut ui = Ui::<Self>::new();
		stencil_kit::install(&mut ui);
		for (i, (name, css)) in SHEETS.iter().enumerate() {
			let errors = ui.add_sheet(name, css, SHEET_LINE * (i as u32 + 1));
			debug_assert!(errors.is_empty(), "{name}: {errors:?}");
		}
		let mut app = Self {
			ui,
			session,
			theme: Theme::Light,
			dark: false,
			regions: Regions::default(),
			topbar: topbar::Topbar::default(),
			sidebar: sidebar::Sidebar::default(),
			tabbar: tabbar::Tabbar::default(),
			lights: None,
			stage: stage::Stage::default(),
			palette: palette::Palette::default(),
			find: find::Find::default(),
			menus: menus::Menus::default(),
			quit: false,
			script: world::Script::default(),
			paste: false,
			system: stencil_window::System::default(),
		};
		shell::mount(&mut app);
		app.render();
		app
	}

	/// Re-renders every view from the session and shows queued toasts and
	/// clipboard writes.
	pub fn render(&mut self) {
		self.apply_theme();
		shell::sync(self);
		topbar::sync(self);
		sidebar::sync(self);
		tabbar::sync(self);
		stage::sync(self);
		find::sync(self);
		palette::sync(self);
		for toast in std::mem::take(&mut self.session.toasts) {
			stencil_kit::toast_level(&mut self.ui, toast.level, &toast.text, &toast.sub);
		}
		if let Some(text) = self.session.clipboard.take() {
			self.ui.input.copied = Some(text);
		}
	}

	/// Applies terminal output and re-renders when anything changed.
	pub fn poll(&mut self) {
		if self.session.poll() {
			self.render();
		}
	}

	/// The theme the settings and the system appearance select.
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
		if theme != self.theme || Theme::current(&self.ui) != theme {
			self.theme = theme;
			theme.apply(&mut self.ui);
			let dark = theme == Theme::Dark;
			self.session.set_dark(dark);
			stage::apply_theme(self, dark);
		}
	}
}

impl HasUi for Tern {
	fn ui(&mut self) -> &mut Ui<Self> {
		&mut self.ui
	}
}

impl TermHost for Tern {
	fn grid(&mut self, id: u64) -> Option<GridMut<'_, Self>> {
		let Self { ui, session, stage, .. } = self;
		let grid = stage.grid_mut(id)?;
		let term = session.pane_mut(id).and_then(|p| p.term.as_mut());
		Some(GridMut { ui, grid, term })
	}

	fn grid_menu(&mut self, id: u64, x: f32, y: f32, selected: bool) {
		menus::pane_menu(self, id, x, y, selected);
	}

	fn grid_keeps(&self, key: &stencil_ui::Key, mods: stencil_ui::Modifiers) -> bool {
		keys::kept(self, key, mods)
	}

	fn grid_typed(&mut self, _id: u64) {
		tabbar::typed(self);
	}

	/// Through the window's system integration (a failure becomes a toast).
	fn open_url(&mut self, url: &str) {
		self.system.open_url(url);
	}

	fn grid_pressed(&mut self, id: u64) {
		menus::close(self);
		if self.session.focus_id() != Some(id) {
			self.session.focus(id);
			self.render();
		}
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
