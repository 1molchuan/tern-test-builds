//! Preferences (Settings…, ⌘,): the kit's sheet docked at the stage's
//! right edge.
//!
//! The kit's preferences in their sheet form ([`stencil_kit::prefs`],
//! [`Form::Sheet`]). The stage gives up the sheet's width (`--tn-sheet` on
//! `<html>`) and its panes stay live beside it, so a theme hovered in the
//! gallery previews on the real terminals. The sheet's left edge is a grip:
//! drag to resize (kept in [`Settings::prefs_width`]), double-click for the
//! default width. The sheet's width and grip are window px; its content
//! follows the font size (`--tn-zoom`, [`zoom`]), keeping its scroll
//! position when the size changes under it.
//!
//! Pages: General (shell, agent command, what new tabs and splits open and
//! where new tabs start, copy on select, the Files pane, auto-save,
//! updates), Appearance (the theme
//! gallery with live preview, appearance, fonts, font size, line height,
//! snapping text to pixels, contrast correction,
//! reduce motion,
//! interface style, program colors;
//! [`appearance`]), Terminal (native program surfaces, the native prompt,
//! its style and shape pickers with rendered samples ([`prompt`]) and its
//! segment designer ([`segments`]), the built-in profile),
//! Databases (the SQLite block's DB Browser for SQLite preferences;
//! [`databases`]), Notebooks (desktop: notebook blocks' kernel, running,
//! editing, outputs and saving; `notebooks`), Carly (desktop: the
//! assistant's model, memory, voice and heartbeat; `carly`),
//! Keyboard (every command's shortcuts, to unbind, record or reset;
//! [`keyboard`]), Git (desktop: git blocks' fetching, history, diffs,
//! identities, SSH, signing, AI, and the focused repository's git-flow, LFS
//! and sparse checkout; `git`), Sessions
//! (the daemon, what reconnects at launch), Hosts (remote hosts and pinned
//! host keys; [`hosts`]) and Advanced (`settings.json`, the config
//! directory, omp's folder). The nav's search finds settings
//! across every page.
//!
//! Every control writes [`Settings`] and saves through
//! [`Session::save_settings`](crate::session::Session::save_settings)
//! (headless sessions never write), so changes apply live. A setting changed
//! elsewhere while the page shows (⌘+, the palette, a reload) rebuilds it.
//!
//! Opening focuses the search field. Keys while focus is in the sheet: the
//! kit page's (`stencil_kit::prefs`: Tab stays in the sheet, ↑↓ rows, ←→
//! pages, ⏎ acts, letters search, Esc one layer back), ⌘F search, ⌘W
//! closes; on the edge grip ←→ resize and ⏎ restores the default width.
//! The theme gallery, the prompt style and shape lists and each of the
//! segment designer's lists are one Tab stop each whose arrows move inside
//! them and on to the rows around them at their ends.
//! With focus in a pane every key is the terminal's, and commands leave the
//! sheet open; closing gives the focused pane its keys back.

mod appearance;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod carly;
mod databases;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub(super) mod git;
mod hosts;
mod keyboard;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
mod notebooks;
mod pages;
mod plugins;
mod prompt;
mod segments;

use std::{fmt, path::PathBuf};

use serde_json::{Value, json};
use stencil_icons::Icon;
use stencil_kit::prefs::{self as kit, Form, Group, PrefsApp};
use stencil_ui::{
	Event, Key, Modifiers, NodeId, PointerButton, ScrollBehavior, ScrollBlock, css::Length, ui,
};
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::{CommandError, Settle};

pub use self::databases::dialog;
use super::{Tern, menus, palette, stage, zoom};
use crate::settings::{DEFAULT_PREFS_WIDTH, MIN_PREFS_WIDTH, Settings};

/// The widest sheet, as a fraction of the panel.
const MAX_WIDTH: f32 = 0.6;

/// A preferences page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
	/// Shell, agent command, tabs, selection.
	General,
	/// Themes, appearance, interface style.
	Appearance,
	/// Program surfaces and the built-in profile.
	Terminal,
	/// The SQLite block (DB Browser for SQLite's preferences).
	Databases,
	/// Notebook blocks: the kernel, running, editing, outputs, saving.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Notebooks,
	/// Carly: her model, memory, voice and heartbeat.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Carly,
	/// Every shortcut.
	Keyboard,
	/// Git blocks and the focused repository.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	Git,
	/// Plugins: which load, reload, install.
	Plugins,
	/// The session daemon and launch.
	Sessions,
	/// Remote hosts and their keys.
	Hosts,
	/// Files and one-time offers.
	Advanced,
}

impl Page {
	/// Every page in nav order.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub const ALL: [Self; 12] = [
		Self::General,
		Self::Appearance,
		Self::Terminal,
		Self::Databases,
		Self::Notebooks,
		Self::Carly,
		Self::Keyboard,
		Self::Git,
		Self::Plugins,
		Self::Sessions,
		Self::Hosts,
		Self::Advanced,
	];
	/// Every page in nav order.
	#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
	pub const ALL: [Self; 9] = [
		Self::General,
		Self::Appearance,
		Self::Terminal,
		Self::Databases,
		Self::Keyboard,
		Self::Plugins,
		Self::Sessions,
		Self::Hosts,
		Self::Advanced,
	];

	/// The page's slug (world commands: `prefs <slug>`).
	pub const fn slug(self) -> &'static str {
		match self {
			Self::General => "general",
			Self::Appearance => "appearance",
			Self::Terminal => "terminal",
			Self::Databases => "databases",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebooks => "notebooks",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly => "carly",
			Self::Keyboard => "keyboard",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git => "git",
			Self::Plugins => "plugins",
			Self::Sessions => "sessions",
			Self::Hosts => "hosts",
			Self::Advanced => "advanced",
		}
	}

	/// The page with `slug`.
	pub fn from_slug(slug: &str) -> Option<Self> {
		Self::ALL.into_iter().find(|p| p.slug() == slug)
	}
}

impl kit::Page for Page {
	fn title(self) -> &'static str {
		match self {
			Self::General => "General",
			Self::Appearance => "Appearance",
			Self::Terminal => "Terminal",
			Self::Databases => "Databases",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebooks => "Notebooks",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly => "Carly",
			Self::Keyboard => "Keyboard",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git => "Git",
			Self::Plugins => "Plugins",
			Self::Sessions => "Sessions",
			Self::Hosts => "Hosts",
			Self::Advanced => "Advanced",
		}
	}

	fn icon(self) -> Icon {
		match self {
			Self::General => Icon::Sliders,
			Self::Appearance => Icon::Sun,
			Self::Terminal => Icon::Terminal,
			Self::Databases => Icon::Database,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebooks => Icon::AppPython,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly => Icon::Sparkle,
			Self::Keyboard => Icon::Keyboard,
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git => Icon::Branch,
			Self::Plugins => Icon::Puzzle,
			Self::Sessions => Icon::Layers,
			Self::Hosts => Icon::Server,
			Self::Advanced => Icon::File,
		}
	}

	fn headline(self) -> &'static str {
		match self {
			Self::General => "Shell, tabs and selection",
			Self::Appearance => "Themes and interface style",
			Self::Terminal => "The terminal itself",
			Self::Databases => "SQLite databases",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebooks => "Jupyter notebooks",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly => "Your assistant",
			Self::Keyboard => "Keyboard shortcuts",
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git => "Git blocks and repositories",
			Self::Plugins => "Luau plugins",
			Self::Sessions => "Sessions that outlive the window",
			Self::Hosts => "Remote hosts",
			Self::Advanced => "Rendering, files and first-run offers",
		}
	}

	fn lead(self) -> &'static str {
		match self {
			Self::General => "What new blocks run, where new tabs start, and what a selection does.",
			Self::Appearance => {
				"Hover a theme to try it on the whole window; click to keep it. Layout, material and \
				 density change the chrome around the terminals."
			},
			Self::Terminal => {
				"How programs and the shell's prompt draw, and the profile Tern is built with."
			},
			Self::Databases => {
				"How database blocks open, browse and edit SQLite files, as DB Browser for SQLite does."
			},
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Notebooks => {
				"Which Python notebook blocks run, and how cells edit, run, show their outputs and \
				 save, as Jupyter does."
			},
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Carly => {
				"Carly (⌘ twice) runs on your omp: she reads and types into your blocks, switches \
				 tabs, opens things and remembers what you tell her. The microphone talks to her out \
				 loud."
			},
			Self::Keyboard => {
				"Every command and its shortcuts: Tern's, or another terminal's over them. Hover a \
				 row: + records a shortcut (keys typed one after another make a sequence, like a \
				 prefix then a key; a modifier tapped alone counts, like ⌘ twice), × on a chord \
				 removes it. Search finds a command by name or by its keys."
			},
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Self::Git => {
				"How git blocks talk to your remotes, how much history they read and how diffs show; \
				 who commits are signed as; and the focused repository's git-flow, LFS and sparse \
				 checkout."
			},
			Self::Plugins => {
				"Plugins add blocks, command lenses, commands and styles, on this machine and on the \
				 hosts you connect to. Each one can be turned off."
			},
			Self::Sessions => {
				"A session daemon owns every program, so closing a window only disconnects it. It \
				 quits by itself once no window and no program is left."
			},
			Self::Hosts => {
				"Machines running tern remote serve, whose sessions join this window, and the host \
				 keys Tern trusts."
			},
			Self::Advanced => {
				"How the window draws, where Tern keeps its settings, and the offers it makes once."
			},
		}
	}
}

/// What the Git page's structure depends on ([`git::Key`]) while it is
/// built (shown, or under a search, which builds every page), else `None`.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
type GitShape = Option<git::Key>;
/// What the Git page's structure depends on: nothing without git blocks.
#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
type GitShape = ();

/// What the pages' structure depends on besides the page: every host's
/// id and connection, whether the daemon is attached, the appearance
/// whose theme the gallery chooses, and, while the Git page is built, its
/// repository and profiles (other pages stay put as focus moves between
/// checkouts).
type Shape = (Vec<(u8, String)>, bool, bool, GitShape, (u64, u64), u64);

/// The mounted preferences.
#[derive(Default)]
pub struct Prefs {
	/// The kit page.
	kit:            kit::Prefs<Tern>,
	/// The theme the gallery previews (catalog index).
	preview:        Option<usize>,
	/// The settings as the page last saw them (text fields aside): a
	/// change from elsewhere rebuilds the page.
	seen:           Option<Settings>,
	/// Where the Hosts page reads pinned keys instead of Tern's
	/// `known_hosts` (automation: a fixture).
	#[cfg(not(target_arch = "wasm32"))]
	known:          Option<PathBuf>,
	/// The edge grip being dragged: pointer x and width at the press.
	grip:           Option<(f32, f32)>,
	/// The `--tn-sheet` width last set (px, 0 while closed).
	width:          Option<u16>,
	/// The font zoom the sheet's content was last laid out at (0 before
	/// the first sync).
	zoom:           f32,
	/// The Terminal page's prompt style and shape pickers.
	prompt:         prompt::Picker,
	/// The Terminal page's prompt segment designer.
	segments:       segments::Designer,
	/// What the prompt pickers preview on every terminal.
	prompt_preview: prompt::Preview,
	/// The adapter the window renders with, once the driver said
	/// ([`set_gpu`]).
	gpu:            Option<stencil_ui::gfx::GpuInfo>,
	/// The Git page's path pickers and AI key field.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	pub(crate) git: git::GitPrefs,
	/// Scheduled task disclosures and the unsaved inline editor.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	carly:          carly::TaskPrefs,
	/// The open dialog the Databases page waits on, and what it picks.
	dialog:         Option<(stencil_window::DialogId, databases::Picking)>,
	/// The Plugins page's Install… field and running install.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	install:        plugins::Install,
}

/// Reports a finished Plugins › Install… (`Tern::poll`).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn poll(app: &mut Tern) {
	plugins::poll(app);
}

/// `settings` without what changes without restructuring the page: the
/// text fields as they are typed, the sheet's width as its edge is dragged.
fn discrete(settings: &Settings) -> Settings {
	Settings {
		shell: String::new(),
		agent_command: String::new(),
		prefs_width: 0,
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		git: git::discrete(&settings.git),
		sqlite: databases::discrete(&settings.sqlite),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		notebook: notebooks::discrete(&settings.notebook),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		carly: carly::discrete(&settings.carly),
		..settings.clone()
	}
}

impl PrefsApp for Tern {
	type Key = Shape;
	type Page = Page;
	type Settings = Settings;

	fn prefs(&mut self) -> &mut kit::Prefs<Self> {
		&mut self.prefs.kit
	}

	fn settings(&mut self) -> &mut Settings {
		&mut self.session.settings
	}

	fn save_settings(&mut self) {
		// Choosing auto-save after a delay shows its Delay row (and hides
		// it again): the page rebuilds.
		let delay =
			|s: &Settings| matches!(s.files.auto_save, crate::settings::AutoSave::AfterDelay(_));
		let rows = self
			.prefs
			.seen
			.as_ref()
			.is_some_and(|seen| delay(seen) != delay(&self.session.settings));
		// A new preset, prefix or modifier swap changes every Keyboard row.
		let keymap = |s: &Settings| (s.keymap, s.keymap_prefix.clone(), s.swap_ctrl_cmd);
		let keys = self
			.prefs
			.seen
			.as_ref()
			.is_some_and(|seen| keymap(seen) != keymap(&self.session.settings));
		// Plugins turned on or off reload in the daemon and this window.
		let switches = |s: &Settings| (s.plugins, s.plugins_disabled.clone());
		let plugins = self
			.prefs
			.seen
			.as_ref()
			.is_some_and(|seen| switches(seen) != switches(&self.session.settings));
		seen(self);
		self.session.save_settings();
		if keys {
			super::keys::apply(self);
		}
		if plugins {
			self.session.reload_plugins();
			crate::plugins::reload(self);
		}
		if rows || keys || plugins {
			kit::refresh(self);
		}
	}

	fn render(&mut self) {
		Self::render(self);
	}

	fn key(&self) -> Shape {
		let hosts = self
			.session
			.hosts()
			.iter()
			.map(|h| {
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
				let update = (
					super::hosts::update::status(self, h.id),
					super::hosts::update::offered(self, h.id),
				);
				#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
				let update = ();
				(
					h.id,
					format!(
						"{} {:?} {:?} {:?} {update:?}",
						h.address(),
						h.state,
						h.identity.as_ref().map(ToString::to_string),
						h.service(),
					),
				)
			})
			.collect();
		let attached = self.session.attached();
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		let git = (self.prefs.kit.page() == Some(Page::Git) || !self.prefs.kit.query().is_empty())
			.then(|| git::key(self));
		#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
		let git = ();
		let plugins = (self.session.plugin_version, self.plugins.version());
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		let tasks = super::carly::tasks::digest(self);
		#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
		let tasks = 0;
		(hosts, attached, self.dark_slot(), git, plugins, tasks)
	}

	fn groups(&self) -> Vec<Group<Page>> {
		const SYSTEM: [Page; 3] = [Page::Sessions, Page::Hosts, Page::Advanced];
		let app = Page::ALL
			.into_iter()
			.filter(|p| !SYSTEM.contains(p))
			.collect();
		vec![Group::new("App", app), Group::new("System", SYSTEM.to_vec())]
	}

	fn build(&mut self, page: Page) {
		self.prefs.prompt = prompt::Picker::default();
		match page {
			Page::General => pages::general(self),
			Page::Appearance => appearance::build(self),
			Page::Terminal => pages::terminal(self),
			Page::Databases => databases::build(self),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Page::Notebooks => notebooks::build(self),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Page::Carly => carly::build(self),
			Page::Keyboard => keyboard::build(self),
			#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
			Page::Git => git::build(self),
			Page::Plugins => plugins::build(self),
			Page::Sessions => pages::sessions(self),
			Page::Hosts => hosts::build(self),
			Page::Advanced => pages::advanced(self),
		}
	}

	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn showing(&mut self, page: Page) {
		if page == Page::Git {
			git::showing(self);
		}
	}

	#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
	fn clearing(&mut self) {
		git::clearing(self);
	}

	fn closed(&mut self) {
		prompt::end_preview(self);
		self.prefs.seen = None;
		self.prefs.prompt = prompt::Picker::default();
		if self.prefs.preview.take().is_some() {
			Self::render(self);
		}
		stage::focus_grid(self);
	}
}

/// Records the settings as the page's own controls left them, so the next
/// sync doesn't rebuild the page for its own change.
fn seen(app: &mut Tern) {
	app.prefs.seen = Some(discrete(&app.session.settings));
}

/// Whether the sheet shows.
pub const fn is_open(app: &Tern) -> bool {
	app.prefs.kit.is_open()
}

/// Whether keyboard focus is in the sheet (else its keys are the
/// terminal's).
pub fn has_focus(app: &Tern) -> bool {
	app.prefs.kit.has_focus(&app.ui)
}

/// Opens the sheet at `page` (the open page, else General) and focuses its
/// search field; already open, it switches page and takes focus.
pub fn open(app: &mut Tern, page: Option<Page>) {
	menus::close(app);
	palette::close(app);
	let page = page
		.or_else(|| app.prefs.kit.page())
		.unwrap_or(Page::General);
	app.ui.blur();
	kit::show(app, page);
	kit::focus_search(app);
}

/// Opens Carly's scheduled task management and reveals its section.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
pub fn open_carly_tasks(app: &mut Tern) {
	open(app, Some(Page::Carly));
	kit::sync(app);
	let section = app
		.ui
		.query_all("#carly-scheduled")
		.ok()
		.and_then(|v| v.first().copied());
	if let Some(section) = section {
		app.ui.scroll_into_view(section, ScrollBlock::Start);
	}
}

/// Opens the Terminal page at the prompt segment designer and focuses its
/// Left list.
pub fn open_prompt_segments(app: &mut Tern) {
	open(app, Some(Page::Terminal));
	kit::sync(app);
	segments::focus_designer(app);
}

/// Closes the sheet (saving pending edits) and gives the terminal focus
/// back; no-op while closed.
pub fn close(app: &mut Tern) {
	kit::close(app);
}

/// Esc: clears the search, else closes the page; `false` while closed.
pub fn escape(app: &mut Tern) -> bool {
	kit::escape(app)
}

/// The sheet's chords while focus is in it: ⌘W closes it, ⌘F searches.
pub fn key(app: &mut Tern, key: &Key, m: Modifiers) -> bool {
	if !has_focus(app) || !m.meta || m.ctrl || m.alt || m.shift {
		return false;
	}
	match key {
		Key::Char('w' | 'W') => {
			close(app);
			true
		},
		Key::Char('f' | 'F') => kit::focus_search(app),
		_ => false,
	}
}

/// Mounts the sheet, closed, at the stage's right edge (`prefs.css` hangs
/// it just outside the stage, so it keeps the stage's top and bottom in
/// every layout), with its resize grip.
pub fn mount(app: &mut Tern) {
	let stage = app.stage.root();
	kit::mount(app, stage, kit::Options { title: "Settings", search: true, form: Form::Sheet });
	let root = app.prefs.kit.root();
	let ui = &mut app.ui;
	let grip = ui!(ui, root =>
		<div class="tn-pf-grip" title="Drag to resize · double-click for the default width"
			role="separator" aria-orientation="vertical" aria-label="Resize settings" tabindex="0"
			on:keydown={grip_key}
			on:pointerdown={grip_down} on:pointermove={grip_move} on:pointerup={grip_up}
			on:dblclick={|app: &mut Tern, _| {
				app.session.settings.prefs_width = DEFAULT_PREFS_WIDTH;
				app.session.save_settings();
				app.render();
			}}/>
	)
	.root;
	let first = app.ui.children(root).first().copied();
	app.ui.insert_before(root, grip, first);
}

/// ← → move the sheet's edge 16 px (⇧: 64), ⏎ restores the default width.
fn grip_key(app: &mut Tern, ev: &mut Event) {
	let m = ev.mods;
	if m.meta || m.ctrl || m.alt {
		return;
	}
	let step = if m.shift { 64.0 } else { 16.0 };
	let now = f32::from(width(app));
	let want = match ev.key {
		Some(Key::Left) => now + step,
		Some(Key::Right) => now - step,
		Some(Key::Enter) => f32::from(DEFAULT_PREFS_WIDTH),
		_ => return,
	};
	ev.prevent();
	ev.stop();
	app.session.settings.prefs_width = fit(app, want);
	app.session.save_settings();
	app.render();
}

/// Starts dragging the sheet's edge.
fn grip_down(app: &mut Tern, ev: &mut Event) {
	if ev.button != PointerButton::Primary {
		return;
	}
	ev.prevent();
	ev.stop();
	app.ui.set_pointer_capture(ev.current);
	app.ui.add_class(ev.current, "dragging");
	app.prefs.grip = Some((ev.x, f32::from(width(app))));
}

/// Follows the pointer with the sheet's edge.
fn grip_move(app: &mut Tern, ev: &mut Event) {
	let Some((x0, w0)) = app.prefs.grip else {
		return;
	};
	app.session.settings.prefs_width = fit(app, w0 + x0 - ev.x);
	sync_width(app);
}

/// Ends the drag and keeps the width.
fn grip_up(app: &mut Tern, ev: &mut Event) {
	if app.prefs.grip.take().is_some() {
		app.ui.remove_class(ev.current, "dragging");
		app.session.save_settings();
		app.render();
	}
}

/// The sheet's width: the setting, [`fit`] to the panel.
fn width(app: &mut Tern) -> u16 {
	fit(app, f32::from(app.session.settings.prefs_width))
}

/// `want` px kept within [`MAX_WIDTH`] of the panel, never under
/// [`MIN_PREFS_WIDTH`].
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "clamped to MIN_PREFS_WIDTH..=u16::MAX"
)]
fn fit(app: &mut Tern, want: f32) -> u16 {
	let min = f32::from(MIN_PREFS_WIDTH);
	let max = (app.ui.rect(app.regions.panel).w * MAX_WIDTH).clamp(min, f32::from(u16::MAX));
	want.clamp(min, max).round() as u16
}

/// Sets `--tn-sheet` on `<html>`: the sheet's width while open, else 0
/// (the stage takes the whole panel again).
fn sync_width(app: &mut Tern) {
	let w = if is_open(app) { width(app) } else { 0 };
	if app.prefs.width == Some(w) {
		return;
	}
	app.prefs.width = Some(w);
	let html = app.ui.root();
	app.ui
		.style(html)
		.var("--tn-sheet", Length::Px(f32::from(w)));
}

/// Sizes the stage around the sheet, rebuilds the sheet when a setting
/// changed elsewhere, then syncs it.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("prefs_sync").entered();
	sync_width(app);
	let open = is_open(app);
	// The font size changed: the document's scroll offset (window px)
	// scales with its content, so the same rows stay in view.
	let zoom = zoom::factor(app);
	let rescroll = (open && app.prefs.zoom > 0.0 && (app.prefs.zoom - zoom).abs() > f32::EPSILON)
		.then(|| scroller(app).map(|s| (s, app.ui.node(s).scroll[1] * zoom / app.prefs.zoom)))
		.flatten();
	app.prefs.zoom = zoom;
	if open {
		let now = discrete(&app.session.settings);
		if app.prefs.seen.as_ref() != Some(&now) {
			if app.prefs.seen.is_some() {
				kit::refresh(app);
			}
			app.prefs.seen = Some(now);
		}
	}
	kit::sync(app);
	if open {
		prompt::sync(app);
		segments::sync(app);
	}
	if let Some((scroll, top)) = rescroll {
		app.ui.scroll_to(scroll, 0.0, top, ScrollBehavior::Instant);
		let focused = app
			.ui
			.focused()
			.filter(|&f| app.ui.ancestors(f).any(|a| a == scroll));
		if let Some(focused) = focused {
			app.ui.scroll_into_view(focused, ScrollBlock::Nearest);
		}
	}
}

/// The sheet's scrolling document (`.pf-scroll`).
fn scroller(app: &Tern) -> Option<NodeId> {
	let root = app.prefs.kit.root();
	app.ui
		.children(root)
		.iter()
		.copied()
		.find(|&n| app.ui.has_class(n, "pf-scroll"))
}

/// omp's themes changed ([`super::theme_picker::catalog`]): the
/// gallery's tiles and preview name catalog indices, so the preview goes
/// and the page rebuilds (the Appearance page also says what omp chooses).
pub fn catalog_changed(app: &mut Tern) {
	app.prefs.preview = None;
	kit::refresh(app);
}

/// The window renders with `info` ([`stencil_window::Doc::gpu`]): the
/// Rendering section names it, and warns when it draws on the CPU.
pub fn set_gpu(app: &mut Tern, info: &stencil_ui::gfx::GpuInfo) {
	app.prefs.gpu = Some(info.clone());
	kit::refresh(app);
}

/// The adapter the window renders with, once the driver said.
pub const fn gpu(app: &Tern) -> Option<&stencil_ui::gfx::GpuInfo> {
	app.prefs.gpu.as_ref()
}

/// The theme the gallery previews, if any ([`super::theme_picker::shown`]).
pub const fn preview(app: &Tern) -> Option<usize> {
	app.prefs.preview
}

/// What the page shows (automation state).
pub fn state(app: &Tern) -> Value {
	let p = &app.prefs;
	match p.kit.page() {
		None => Value::Null,
		Some(page) => json!({
			"page": page.slug(),
			"query": p.kit.query(),
			"preview": p.preview.and_then(|i| app.session.themes.get(i)).map(|t| t.name.clone()),
			"prompt_preview": prompt::state(app),
		}),
	}
}

/// A preferences world command (see `world`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Script {
	/// `prefs [<page>]`: open the page (default: the open one, else
	/// General).
	Open(Option<Page>),
	/// `prefs search "<query>"`: type into the search field.
	Search(String),
	/// `prefs preview "<theme>"`: preview a theme in the gallery as if
	/// hovered.
	Preview(String),
	/// `prefs known-hosts "<file>"`: read pinned host keys from this file.
	KnownHosts(PathBuf),
	/// `prefs close`.
	Close,
}

impl Script {
	/// Parses the words after `prefs`; `resolve` turns a fixture path into
	/// a real one.
	///
	/// # Errors
	/// An unknown page or subcommand, or a missing argument.
	pub fn parse(
		words: &[&str],
		resolve: impl Fn(&str) -> Result<PathBuf, String>,
	) -> Result<Self, String> {
		let rest = || {
			words
				.get(1..)
				.map(|w| w.join(" "))
				.filter(|w| !w.is_empty())
		};
		match words.first().copied() {
			None => Ok(Self::Open(None)),
			Some("search") => Ok(Self::Search(rest().unwrap_or_default())),
			Some("preview") => rest()
				.map(Self::Preview)
				.ok_or_else(|| String::from("prefs preview takes a theme")),
			Some("known-hosts") => rest()
				.ok_or_else(|| String::from("prefs known-hosts takes a file"))
				.and_then(|p| resolve(&p))
				.map(Self::KnownHosts),
			Some("close") => Ok(Self::Close),
			Some(slug) => Page::from_slug(slug)
				.map(|p| Self::Open(Some(p)))
				.ok_or_else(|| {
					format!(
						"prefs takes a page ({}), search, preview, known-hosts or close",
						Page::ALL.map(Page::slug).join(", ")
					)
				}),
		}
	}

	/// Runs it and settles.
	///
	/// # Errors
	/// A theme no gallery tile shows.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn run(&self, app: &mut Tern) -> Result<Settle<Tern>, CommandError> {
		match self {
			Self::Open(page) => open(app, *page),
			Self::Search(query) => {
				if !is_open(app) {
					open(app, None);
				}
				kit::set_query(app, query);
			},
			Self::Preview(name) => {
				let index = app
					.session
					.themes
					.position(name)
					.ok_or_else(|| CommandError::Failed(format!("no theme called {name:?}")))?;
				appearance::preview(app, Some(index));
			},
			Self::KnownHosts(path) => {
				app.prefs.known = Some(path.clone());
				kit::refresh(app);
				app.render();
			},
			Self::Close => close(app),
		}
		Ok(Settle::After(450.0))
	}
}

impl fmt::Display for Script {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Open(None) => write!(f, "prefs"),
			Self::Open(Some(page)) => write!(f, "prefs {}", page.slug()),
			Self::Search(query) => write!(f, "prefs search {query:?}"),
			Self::Preview(name) => write!(f, "prefs preview {name:?}"),
			Self::KnownHosts(path) => write!(f, "prefs known-hosts {:?}", path.display().to_string()),
			Self::Close => write!(f, "prefs close"),
		}
	}
}
