//! Every app command: its label, icon and shortcut for the palette, menus
//! and tooltips, and what it does. The keyboard map (`keys`), the palette
//! and the menus all run commands through [`Command::run`].
//!
//! Shortcuts shown are the baked profile's bindings (`⌃⇧…`) where
//! it has one, else Tern's macOS chord; both work (see `keys`).

use stencil_icons::Icon;

use super::{Tern, find, menus, palette, stage};
use crate::{
	layout::{Axis, Dir},
	session::Scroll,
	settings::{self, Layout},
};

/// One-step font size change (px).
const FONT_STEP: u16 = 1;

/// An app command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
	/// Open a tab in the focused pane's directory.
	NewTab,
	/// Open another Tern window in the focused pane's directory.
	NewWindow,
	/// Split the focused pane side by side.
	SplitRight,
	/// Split the focused pane stacked.
	SplitDown,
	/// Close the focused pane.
	ClosePane,
	/// Close the active tab.
	CloseTab,
	/// Zoom the focused pane or restore it.
	Zoom,
	/// Even out the active tab's splits.
	Equalize,
	/// Focus the next pane.
	NextPane,
	/// Focus the previous pane.
	PrevPane,
	/// Activate the next tab.
	NextTab,
	/// Activate the previous tab.
	PrevTab,
	/// Move the active tab right.
	MoveTabRight,
	/// Move the active tab left.
	MoveTabLeft,
	/// Rename the active tab.
	Rename,
	/// Copy the focused pane's selection.
	Copy,
	/// Paste the clipboard into the focused pane.
	Paste,
	/// Paste the focused pane's selection into it.
	PasteSelection,
	/// Find in the focused pane's scrollback.
	Find,
	/// Scroll one line up.
	LineUp,
	/// Scroll one line down.
	LineDown,
	/// Scroll a page up.
	PageUp,
	/// Scroll a page down.
	PageDown,
	/// Scroll to the oldest line.
	ScrollTop,
	/// Scroll back to the live screen.
	ScrollBottom,
	/// Scroll to the previous prompt.
	PromptUp,
	/// Scroll to the next prompt.
	PromptDown,
	/// Write the focused pane's scrollback to a file and open it.
	OpenScrollback,
	/// Clear the focused pane's screen and scrollback.
	Clear,
	/// Restart the focused pane's shell.
	Restart,
	/// Larger text.
	FontUp,
	/// Smaller text.
	FontDown,
	/// Default text size.
	FontReset,
	/// Cycle the theme: system, light, dark.
	Theme,
	/// Collapse or expand the sidebar.
	Sidebar,
	/// Switch to the next layout.
	NextLayout,
	/// Switch to this layout.
	Layout(Layout),
	/// Open `settings.json`.
	OpenConfig,
	/// Re-read `settings.json`.
	ReloadConfig,
	/// Quit Tern.
	Quit,
}

impl Command {
	/// Palette order.
	pub const ALL: [Self; 45] = [
		Self::NewTab,
		Self::NewWindow,
		Self::SplitRight,
		Self::SplitDown,
		Self::Zoom,
		Self::Equalize,
		Self::NextPane,
		Self::PrevPane,
		Self::NextTab,
		Self::PrevTab,
		Self::MoveTabRight,
		Self::MoveTabLeft,
		Self::Find,
		Self::Copy,
		Self::Paste,
		Self::PasteSelection,
		Self::PromptUp,
		Self::PromptDown,
		Self::LineUp,
		Self::LineDown,
		Self::PageUp,
		Self::PageDown,
		Self::ScrollTop,
		Self::ScrollBottom,
		Self::OpenScrollback,
		Self::Clear,
		Self::Restart,
		Self::Rename,
		Self::FontUp,
		Self::FontDown,
		Self::FontReset,
		Self::Theme,
		Self::NextLayout,
		Self::Layout(Layout::Classic),
		Self::Layout(Layout::Edge),
		Self::Layout(Layout::Strip),
		Self::Layout(Layout::Rail),
		Self::Layout(Layout::Float),
		Self::Layout(Layout::Tiles),
		Self::Sidebar,
		Self::OpenConfig,
		Self::ReloadConfig,
		Self::ClosePane,
		Self::CloseTab,
		Self::Quit,
	];

	/// Palette label.
	pub const fn label(self) -> &'static str {
		match self {
			Self::NewTab => "New tab",
			Self::NewWindow => "New window",
			Self::SplitRight => "Split right",
			Self::SplitDown => "Split down",
			Self::ClosePane => "Close pane",
			Self::CloseTab => "Close tab",
			Self::Zoom => "Zoom pane",
			Self::Equalize => "Even out splits",
			Self::NextPane => "Next pane",
			Self::PrevPane => "Previous pane",
			Self::NextTab => "Next tab",
			Self::PrevTab => "Previous tab",
			Self::MoveTabRight => "Move tab right",
			Self::MoveTabLeft => "Move tab left",
			Self::Rename => "Rename tab…",
			Self::Copy => "Copy",
			Self::Paste => "Paste",
			Self::PasteSelection => "Paste selection",
			Self::Find => "Find in scrollback",
			Self::LineUp => "Scroll up a line",
			Self::LineDown => "Scroll down a line",
			Self::PageUp => "Scroll up a page",
			Self::PageDown => "Scroll down a page",
			Self::ScrollTop => "Scroll to top",
			Self::ScrollBottom => "Scroll to bottom",
			Self::PromptUp => "Jump to previous prompt",
			Self::PromptDown => "Jump to next prompt",
			Self::OpenScrollback => "Open scrollback in editor",
			Self::Clear => "Clear screen and scrollback",
			Self::Restart => "Restart shell",
			Self::FontUp => "Increase font size",
			Self::FontDown => "Decrease font size",
			Self::FontReset => "Reset font size",
			Self::Theme => "Change theme",
			Self::Sidebar => "Toggle sidebar",
			Self::NextLayout => "Next layout",
			Self::Layout(Layout::Classic) => "Layout: Classic",
			Self::Layout(Layout::Edge) => "Layout: Edge",
			Self::Layout(Layout::Strip) => "Layout: Strip",
			Self::Layout(Layout::Rail) => "Layout: Rail",
			Self::Layout(Layout::Float) => "Layout: Float",
			Self::Layout(Layout::Tiles) => "Layout: Tiles",
			Self::OpenConfig => "Open settings file",
			Self::ReloadConfig => "Reload settings",
			Self::Quit => "Quit Tern",
		}
	}

	/// Shortcut keycaps (empty: palette only).
	pub const fn keys(self) -> &'static [&'static str] {
		match self {
			Self::NewTab => &["⌃", "⇧", "T"],
			Self::NewWindow => &["⌃", "⇧", "N"],
			Self::SplitRight => &["⌃", "⇧", "↵"],
			Self::SplitDown => &["⌃", "⇧", "O"],
			Self::ClosePane => &["⌃", "⇧", "W"],
			Self::CloseTab => &["⌃", "⇧", "Q"],
			Self::Zoom => &["⌃", "⇧", "R"],
			Self::Equalize => &["⌃", "⌘", "="],
			Self::NextPane => &["⌃", "⇧", "]"],
			Self::PrevPane => &["⌃", "⇧", "["],
			Self::NextTab => &["⌃", "⇧", "→"],
			Self::PrevTab => &["⌃", "⇧", "←"],
			Self::MoveTabRight => &["⌃", "⇧", "."],
			Self::MoveTabLeft => &["⌃", "⇧", ","],
			Self::Rename => &["⌃", "⌥", "⇧", "T"],
			Self::Copy => &["⌃", "⇧", "C"],
			Self::Paste => &["⌃", "⇧", "V"],
			Self::PasteSelection => &["⌃", "⇧", "S"],
			Self::Find => &["⌘", "F"],
			Self::LineUp => &["⌃", "⇧", "↑"],
			Self::LineDown => &["⌃", "⇧", "↓"],
			Self::PageUp => &["⇧", "⇞"],
			Self::PageDown => &["⇧", "⇟"],
			Self::ScrollTop => &["↖"],
			Self::ScrollBottom => &["↘"],
			Self::PromptUp => &["⌃", "⇧", "Z"],
			Self::PromptDown => &["⌃", "⇧", "X"],
			Self::OpenScrollback => &["⌃", "⇧", "H"],
			Self::Clear => &["⇧", "⌘", "K"],
			Self::Restart => &[],
			Self::FontUp => &["⌃", "⇧", "="],
			Self::FontDown => &["⌃", "⇧", "−"],
			Self::FontReset => &["⌃", "⇧", "⌫"],
			Self::Theme | Self::Layout(_) => &[],
			Self::Sidebar => &["⌃", "⌘", "S"],
			Self::NextLayout => &["⌃", "⌘", "L"],
			Self::OpenConfig => &["⌃", "⇧", "F2"],
			Self::ReloadConfig => &["⌃", "⇧", "F5"],
			Self::Quit => &["⌘", "Q"],
		}
	}

	/// Tooltip: the label and its shortcut (`Split right  ⌃⇧↵`).
	pub fn title(self) -> String {
		let keys = self.keys().concat();
		if keys.is_empty() { self.label().to_owned() } else { format!("{}  {keys}", self.label()) }
	}

	/// Menu sub-label: the shortcut's keycaps run together.
	pub fn shortcut(self) -> String {
		self.keys().concat()
	}

	/// Palette icon.
	pub const fn icon(self) -> Icon {
		match self {
			Self::NewTab => Icon::Plus,
			Self::NewWindow => Icon::Open,
			Self::SplitRight | Self::Equalize => Icon::Split,
			Self::SplitDown => Icon::SplitDown,
			Self::ClosePane | Self::CloseTab | Self::Quit => Icon::X,
			Self::Zoom => Icon::Expand,
			Self::NextPane | Self::NextTab | Self::PromptDown | Self::LineDown | Self::PageDown => {
				Icon::Chev
			},
			Self::PrevPane | Self::PrevTab | Self::PromptUp | Self::LineUp | Self::PageUp => {
				Icon::ChevUp
			},
			Self::MoveTabRight => Icon::ChevR,
			Self::MoveTabLeft => Icon::Back,
			Self::ScrollTop => Icon::Push,
			Self::ScrollBottom => Icon::Pull,
			Self::Rename => Icon::Pen,
			Self::Copy => Icon::Copy,
			Self::Paste | Self::PasteSelection => Icon::Doc,
			Self::Find => Icon::Search,
			Self::OpenScrollback => Icon::File,
			Self::Clear => Icon::Trash,
			Self::Restart => Icon::Rewind,
			Self::FontUp => Icon::ZoomIn,
			Self::FontDown => Icon::ZoomOut,
			Self::FontReset => Icon::Type,
			Self::Theme => Icon::Sun,
			Self::Sidebar => Icon::Sidebar,
			Self::NextLayout | Self::Layout(_) => Icon::Layers,
			Self::OpenConfig | Self::ReloadConfig => Icon::Sliders,
		}
	}

	/// Whether the command is destructive (the palette tints it).
	pub const fn danger(self) -> bool {
		matches!(self, Self::ClosePane | Self::CloseTab | Self::Quit)
	}

	/// Runs the command and re-renders.
	pub fn run(self, app: &mut Tern) {
		menus::close(app);
		let s = &mut app.session;
		let font = s.settings.font_size;
		match self {
			Self::NewTab => s.new_tab(),
			Self::NewWindow => new_window(app),
			Self::SplitRight => s.split(Axis::Row),
			Self::SplitDown => s.split(Axis::Column),
			Self::ClosePane => s.close_focused(),
			Self::CloseTab => {
				let active = s.active;
				s.close_tab(active);
			},
			Self::Zoom => s.toggle_zoom(),
			Self::Equalize => s.equalize(),
			Self::NextPane => s.focus_cycle(1),
			Self::PrevPane => s.focus_cycle(-1),
			Self::NextTab => s.cycle_tab(1),
			Self::PrevTab => s.cycle_tab(-1),
			Self::MoveTabRight => s.move_tab(1),
			Self::MoveTabLeft => s.move_tab(-1),
			Self::Rename => {
				palette::close(app);
				menus::rename(app);
				return;
			},
			Self::Copy => {
				if let Some(id) = s.focus_id() {
					super::keys::copy(app, id);
				}
				return;
			},
			// The clipboard is read on the host side (`Doc::sync`).
			Self::Paste => app.paste = true,
			Self::PasteSelection => {
				let text = s
					.focused()
					.and_then(|p| p.term.as_ref())
					.and_then(|t| t.screen().selection_text())
					.filter(|t| !t.is_empty());
				if let Some(text) = text {
					s.paste(&text);
				}
			},
			Self::Find => {
				palette::close(app);
				find::open(app);
				return;
			},
			Self::LineUp => s.scroll(Scroll::Lines(1)),
			Self::LineDown => s.scroll(Scroll::Lines(-1)),
			Self::PageUp => s.scroll(Scroll::Pages(1)),
			Self::PageDown => s.scroll(Scroll::Pages(-1)),
			Self::ScrollTop => s.scroll(Scroll::Top),
			Self::ScrollBottom => s.scroll(Scroll::Bottom),
			Self::PromptUp | Self::PromptDown => {
				let delta = if self == Self::PromptUp { -1 } else { 1 };
				jump_prompt(app, delta);
				return;
			},
			Self::OpenScrollback => open_scrollback(app),
			Self::Clear => {
				if let Some(id) = s.focus_id() {
					s.clear(id);
				}
			},
			Self::Restart => {
				if let Some(id) = s.focus_id() {
					s.restart(id);
				}
			},
			Self::FontUp => s.set_font(font.saturating_add(FONT_STEP)),
			Self::FontDown => s.set_font(font.saturating_sub(FONT_STEP)),
			Self::FontReset => s.set_font(settings::DEFAULT_FONT),
			Self::Theme => s.cycle_theme(),
			Self::Sidebar => s.toggle_sidebar(),
			Self::NextLayout => s.set_layout(s.settings.layout.next()),
			Self::Layout(layout) => s.set_layout(layout),
			Self::OpenConfig => open_config(app),
			Self::ReloadConfig => {
				s.reload_settings();
				stencil_kit::toast(&mut app.ui, "Reloaded settings", "settings.json");
			},
			Self::Quit => app.quit = true,
		}
		app.render();
	}
}

/// Scrolls the focused pane `delta` prompts (shell integration marks).
fn jump_prompt(app: &mut Tern, delta: i32) {
	let Some(id) = app.session.focus_id() else {
		return;
	};
	if let Some(term) = app.session.pane_mut(id).and_then(|p| p.term.as_mut()) {
		term.screen_mut().scroll_to_prompt(delta);
	}
	stage::sync(app);
}

/// Starts another Tern process (another window) in the focused pane's
/// directory.
fn new_window(app: &mut Tern) {
	let dir = app.session.focused().map(|p| p.cwd.clone());
	let spawned = std::env::current_exe().and_then(|exe| {
		let mut command = std::process::Command::new(exe);
		if let Some(dir) = dir {
			command.arg("--dir").arg(dir);
		}
		command.spawn()
	});
	if let Err(error) = spawned {
		stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Could not open a window",
			&error.to_string(),
		);
	}
}

/// Writes the focused pane's scrollback to a temporary file and opens it in
/// the default editor.
fn open_scrollback(app: &mut Tern) {
	let Some(pane) = app.session.focused() else {
		return;
	};
	let Some(text) = pane.term.as_ref().map(|t| t.screen().scrollback_text()) else {
		return;
	};
	let path = std::env::temp_dir().join(format!("tern-scrollback-{}-{}.txt", std::process::id(), pane.id));
	match std::fs::write(&path, text) {
		Ok(()) => app.system.open_path(path),
		Err(error) => stencil_kit::toast_level(
			&mut app.ui,
			stencil_kit::ToastLevel::Error,
			"Could not write the scrollback",
			&error.to_string(),
		),
	}
}

/// Opens `settings.json` (saving the current settings first so it exists).
fn open_config(app: &mut Tern) {
	app.session.save_settings();
	if let Some(dir) = settings::config_dir() {
		app.system.open_path(dir.join("settings.json"));
	}
}

/// Moves focus to the pane in direction `dir`.
pub fn focus_dir(app: &mut Tern, dir: Dir) {
	if app.session.focus_dir(dir) {
		app.render();
	}
}

/// Moves the focused pane's nearest divider in direction `dir`.
pub fn resize(app: &mut Tern, dir: Dir) {
	app.session.resize(dir);
	app.render();
}
