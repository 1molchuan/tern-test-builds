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
//! position when the size changes under it. Under the phone shell
//! ([`super::phone`]) the sheet covers the window as the kit's stack: the
//! pages as a list, each pushed with a back arrow.
//!
//! Pages: General (shell, what new tabs and splits open,
//! where new tabs start and the start folder, copy on select, the Files
//! pane, auto-save,
//! updates), Agents (the default agent and where it opens; desktop: native
//! chats and custom ACP agents; [`agents`]), Appearance (the theme
//! gallery with live preview, appearance, fonts, font size, line height,
//! snapping text to pixels, contrast correction,
//! reduce motion,
//! interface style;
//! [`appearance`]), Terminal (native program surfaces, the native prompt,
//! its style and shape pickers with rendered samples ([`prompt`]) and its
//! segment designer ([`segments`]), the built-in profile), Lenses (a
//! switch per built-in command lens; [`lenses`]),
//! Databases (the SQLite block's preferences;
//! [`databases`]), Notebooks (notebook blocks' kernel, running,
//! editing, outputs and saving; [`notebooks`]), Carly (the assistant's
//! model, memory, voice and heartbeat; `carly`),
//! Keyboard (every command's shortcuts, to unbind, record or reset;
//! [`keyboard`]), Git (git blocks' fetching, history, diffs, identities,
//! SSH, signing, AI, and the focused repository's git-flow, LFS and sparse
//! checkout; [`git`]), Sessions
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
//! The Close block and Close tab keys close the sheet wherever focus is
//! (`keys::pressed`), so they never end a block behind it.
//! The theme gallery, the prompt style and shape lists and each of the
//! segment designer's lists are one Tab stop each whose arrows move inside
//! them and on to the rows around them at their ends.
//! With focus in a pane every other key is the terminal's, and commands
//! leave the sheet open; closing gives the focused pane its keys back.

mod agents;
mod appearance;
mod carly;
mod databases;
pub(super) mod git;
pub(crate) mod host;
mod hosts;
mod keyboard;
mod lenses;
mod notebooks;
mod pages;
mod phone;
mod plugins;
mod prompt;
mod remote;
mod segments;

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

pub use remote::At;
use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use stencil_harness::{CommandError, Settle};
use stencil_kit::prefs::{self as kit, Form, Group, PrefsApp};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, Key, Modifiers, NodeId, PointerButton, ScrollBehavior, ScrollBlock, css::Length, ui,
};
use stencil_window::grammar::Grammar;

use super::{Tern, fixture::Fixture, menus, palette, stage, zoom};
use crate::settings::{DEFAULT_PREFS_WIDTH, MIN_PREFS_WIDTH, Settings};

/// The widest sheet, as a fraction of the panel.
const MAX_WIDTH: f32 = 0.6;

/// A preferences page, spelled by its slug (`prefs appearance`, the
/// `state` JSON's `page`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
pub enum Page {
	/// Shell, tabs, selection.
	#[op("general")]
	General,
	/// The default agent, agent notifications, ACP chats, ACP agents.
	#[op("agents")]
	Agents,
	/// Themes, appearance, interface style.
	#[op("appearance")]
	Appearance,
	/// Program surfaces and the built-in profile.
	#[op("terminal")]
	Terminal,
	/// The built-in command lenses, each with a switch.
	#[op("lenses")]
	Lenses,
	/// The SQLite block's preferences.
	#[op("databases")]
	Databases,
	/// Notebook blocks: the kernel, running, editing, outputs, saving.
	#[op("notebooks")]
	Notebooks,
	/// Carly: her model, memory, voice and heartbeat.
	#[op("carly")]
	Carly,
	/// Every shortcut.
	#[op("keyboard")]
	Keyboard,
	/// Git blocks and the focused repository.
	#[op("git")]
	Git,
	/// Plugins: which load, reload, install.
	#[op("plugins")]
	Plugins,
	/// The session daemon and launch.
	#[op("sessions")]
	Sessions,
	/// Remote hosts and their keys.
	#[op("hosts")]
	Hosts,
	/// Files and one-time offers.
	#[op("advanced")]
	Advanced,
}

impl Page {
	/// Every page in nav order.
	pub const ALL: [Self; 14] = [
		Self::General,
		Self::Agents,
		Self::Appearance,
		Self::Terminal,
		Self::Lenses,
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
}

impl kit::Page for Page {
	type Icon = Icon;

	fn title(self) -> &'static str {
		match self {
			Self::General => "General",
			Self::Agents => "Agents",
			Self::Appearance => "Appearance",
			Self::Terminal => "Terminal",
			Self::Lenses => "Lenses",
			Self::Databases => "Databases",
			Self::Notebooks => "Notebooks",
			Self::Carly => "Carly",
			Self::Keyboard => "Keyboard",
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
			Self::Agents => Icon::User,
			Self::Appearance => Icon::Sun,
			Self::Terminal => Icon::Terminal,
			Self::Lenses => Icon::Eye,
			Self::Databases => Icon::Database,
			Self::Notebooks => Icon::AppPython,
			Self::Carly => Icon::Sparkle,
			Self::Keyboard => Icon::Keyboard,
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
			Self::Agents => "Coding agents",
			Self::Appearance => "Themes and interface style",
			Self::Terminal => "The terminal itself",
			Self::Lenses => "Native views of commands",
			Self::Databases => "SQLite databases",
			Self::Notebooks => "Jupyter notebooks",
			Self::Carly => "Your assistant",
			Self::Keyboard => "Keyboard shortcuts",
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
			Self::Agents => {
				"What agent blocks run and where they open, when agents notify you while Tern is in \
				 the background, and the ACP agents Tern opens in its own chat."
			},
			Self::Appearance => {
				"Hover a theme to try it on the whole window; click to keep it. Layout, material and \
				 density change the chrome around the terminals."
			},
			Self::Terminal => {
				"How programs and the shell's prompt draw, and the profile Tern is built with."
			},
			Self::Lenses => {
				"Commands Tern recognizes show their output as native views, the raw output one click \
				 away. Turn a lens off and its commands print plain text from their next run; Terminal \
				 › Native command output turns them all off."
			},
			Self::Databases => "How database blocks open, browse and edit SQLite files.",
			Self::Notebooks => {
				"Which Python notebook blocks run, and how cells edit, run, show their outputs and \
				 save, as Jupyter does."
			},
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

/// What the pages' structure depends on besides the page: every host's
/// id and connection, whether the daemon is attached, the appearance
/// whose theme the gallery chooses, and, while the Git page is built
/// (shown, or under a search, which builds every page), its repository
/// and profiles ([`git::Key`]; other pages stay put as focus moves between
/// checkouts), the agents found and their installs, the focused tab's
/// remote host with its settings ([`remote::key`]), and what the Agents
/// page says about notifications reaching a phone ([`agents::push_line`])
/// and whether it offers Live Activity.
type Shape = (
	Vec<(u8, String)>,
	bool,
	bool,
	Option<git::Key>,
	(u64, u64),
	u64,
	u64,
	Option<(u8, u64, Vec<(String, At)>)>,
	Option<crate::session::hosts::HostId>,
	(Option<String>, bool),
);

/// The mounted preferences.
#[derive(Default)]
pub struct Prefs {
	/// The kit page.
	kit:            kit::Prefs<Tern>,
	/// The rows' machines while the focused tab runs on a remote host.
	remote:         remote::Remote,
	/// The theme the gallery previews (catalog index).
	preview:        Option<usize>,
	/// The phone's Appearance page: Recent themes and the peek.
	look:           appearance::Look,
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
	/// The host whose page shows over Hosts on the phone (a level inside it).
	host:           Option<crate::session::hosts::HostId>,
	/// The phone's Hosts page as it last showed the hosts: a change
	/// rebuilds it.
	hosts_seen:     Option<host::Seen>,
	/// A phone host page's countdown to its link's next try.
	countdown:      host::Countdown,
	/// The phone's edge pull (Back's twin).
	edge:           phone::Edge,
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
	pub(crate) git: git::GitPrefs,
	/// Scheduled task disclosures and the unsaved inline editor.
	carly:          carly::TaskPrefs,
	/// The Plugins page's Install… field and running install.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	install:        plugins::Install,
	/// Whether the Hosts › Cloud section's self-hosted API key is saved.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	api_key:        hosts::ApiKey,
}

/// Reports a finished Plugins › Install… and applies a finished Hosts ›
/// Cloud API key read, store or clear (`Tern::poll`).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn poll(app: &mut Tern) {
	plugins::poll(app);
	hosts::poll(app);
}

/// `settings` without what changes without restructuring the page: the
/// text fields as they are typed, the sheet's width as its edge is dragged,
/// the parked panes' pile as it is dragged along the stage's edge or sized.
fn discrete(settings: &Settings) -> Settings {
	Settings {
		shell: String::new(),
		agent_command: String::new(),
		start_folder: String::new(),
		omp_dir: String::new(),
		font_family: String::new(),
		font_family_bold: String::new(),
		font_family_italic: String::new(),
		font_family_bold_italic: String::new(),
		code_font: String::new(),
		ui_font: String::new(),
		program_icons: std::collections::BTreeMap::new(),
		adjust_cell_width: stencil_termview::CellAdjust::NONE,
		adjust_cell_height: stencil_termview::CellAdjust::NONE,
		prefs_width: 0,
		park_pile: 0.0,
		park_pile_size: 0.0,
		git: git::discrete(&settings.git),
		sqlite: databases::discrete(&settings.sqlite),
		notebook: notebooks::discrete(&settings.notebook),
		carly: carly::discrete(&settings.carly),
		agents: agents::discrete(&settings.agents),
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		cloud: hosts::discrete(&settings.cloud),
		..settings.clone()
	}
}

/// A switch in row slot `ctl`, named `label`, that is on while the id list
/// `off` picks out of the settings (`plugins_disabled`, `lenses_disabled`)
/// leaves `id` out: a click takes `id` out of the list or puts it in, and
/// saves.
fn off_switch(
	app: &mut Tern,
	ctl: NodeId,
	label: &str,
	id: String,
	off: fn(&mut Settings) -> &mut Vec<String>,
) {
	let at = remote::place(app, ctl, &|s| {
		flip(off(s), &id);
	});
	let on = !off(remote::settings(app, at)).contains(&id);
	stencil_ui::Component::mount(
		stencil_kit::Switch::default()
			.checked(on)
			.aria_label(label.to_owned())
			.on_change(move |app: &mut Tern, _| {
				flip(off(remote::settings(app, at)), &id);
				PrefsApp::save_settings(app, at);
			}),
		&mut app.ui,
		ctl,
	);
}

/// Takes `id` out of the id list `list` or puts it in; true when it took it
/// out (what [`off_switch`] turns on).
fn flip(list: &mut Vec<String>, id: &str) -> bool {
	if let Some(at) = list.iter().position(|d| d == id) {
		list.remove(at);
		true
	} else {
		list.push(id.to_owned());
		false
	}
}

impl PrefsApp for Tern {
	type Key = Shape;
	type Page = Page;
	type Place = At;
	type Settings = Settings;

	const OWN: At = At::Client;

	fn prefs(&mut self) -> &mut kit::Prefs<Self> {
		&mut self.prefs.kit
	}

	fn settings(&mut self, at: At) -> &mut Settings {
		remote::settings(self, at)
	}

	fn place(&mut self, ctl: NodeId, probe: &dyn Fn(&mut Settings)) -> At {
		remote::place(self, ctl, probe)
	}

	fn save_settings(&mut self, at: At) {
		if at == At::Host && remote::save(self) {
			return;
		}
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
		// Another renderer shows (or hides) the Restart row.
		let renderer = self
			.prefs
			.seen
			.as_ref()
			.is_some_and(|seen| seen.renderer != self.session.settings.renderer);
		// Choosing a cloud provider shows (or hides) the self-hosted rows
		// (typing an http:// URL rebuilds through `sync`'s discrete check).
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		let cloud = self
			.prefs
			.seen
			.as_ref()
			.is_some_and(|seen| seen.cloud.provider != self.session.settings.cloud.provider);
		#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
		let cloud = false;
		seen(self);
		self.session.save_settings();
		if keys {
			super::keys::apply(self);
		}
		if plugins {
			self.session.reload_plugins();
			crate::plugins::reload(self);
		}
		if rows || keys || plugins || renderer || cloud {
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
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
				let update = (
					super::hosts::update::status(self, h.id),
					super::hosts::update::offered(self, h.id),
				);
				#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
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
		let git = (self.prefs.kit.page() == Some(Page::Git) || !self.prefs.kit.query().is_empty())
			.then(|| git::key(self));
		let plugins = (self.session.plugin_version, self.plugins.version());
		let tasks = super::carly::tasks::digest(self);
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		let agents = self.session.agents.rev();
		#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
		let agents = 0;
		let remote = remote::key(self);
		#[cfg(not(target_arch = "wasm32"))]
		let push = (agents::push_line(self), crate::view::push::live_offered(self));
		#[cfg(target_arch = "wasm32")]
		let push = (None, false);
		let host = self.prefs.host;
		(hosts, attached, self.dark_slot(), git, plugins, tasks, agents, remote, host, push)
	}

	fn groups(&self) -> Vec<Group<Page>> {
		if super::phone::on(self) {
			return phone::groups();
		}
		const SYSTEM: [Page; 3] = [Page::Sessions, Page::Hosts, Page::Advanced];
		let app = Page::ALL
			.into_iter()
			.filter(|p| !SYSTEM.contains(p))
			.collect();
		vec![Group::new("App", app), Group::new("System", SYSTEM.to_vec())]
	}

	fn build(&mut self, page: Page) {
		match page {
			Page::General => pages::general(self),
			Page::Agents => agents::build(self),
			Page::Appearance => appearance::build(self),
			Page::Terminal => pages::terminal(self),
			Page::Lenses => lenses::build(self),
			Page::Databases => databases::build(self),
			Page::Notebooks => notebooks::build(self),
			Page::Carly => carly::build(self),
			Page::Keyboard => keyboard::build(self),
			Page::Git => git::build(self),
			Page::Plugins => plugins::build(self),
			Page::Sessions => pages::sessions(self),
			Page::Hosts if super::phone::on(self) => host::build(self),
			Page::Hosts => hosts::build(self),
			Page::Advanced => pages::advanced(self),
		}
		// The phone's host list and pages hold machines, not settings.
		if !(page == Page::Hosts && super::phone::on(self)) {
			remote::mark_rest(self);
		}
	}

	fn showing(&mut self, page: Page) {
		self.prefs.host = None;
		if page == Page::Git {
			git::showing(self);
		}
	}

	/// Forgets the prompt pickers here rather than in each page's build: the
	/// search results build every page, and the pages after Terminal would
	/// drop its pickers before they drew.
	fn clearing(&mut self) {
		self.prefs.prompt = prompt::Picker::default();
		git::clearing(self);
		remote::clearing(self);
	}

	fn subpage(&self) -> Option<String> {
		let id = self.prefs.host?;
		self.session.host(id).map(|h| h.name.clone())
	}

	fn leave_subpage(&mut self) {
		self.prefs.host = None;
	}

	fn nav_row(&mut self, page: Page, row: NodeId) {
		phone::nav_row(self, page, row);
	}

	fn nav_group(&mut self, label: &'static str, items: NodeId) {
		phone::nav_group(self, label, items);
	}

	fn suggest(&mut self, label: &str, value: &str) -> Vec<String> {
		phone::suggest(label, value)
	}

	fn feel(&mut self, feel: kit::Feel) {
		phone::feel(self, feel);
	}

	fn closed(&mut self) {
		self.prefs.host = None;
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

/// Opens the sheet at `page` (the open page, else General).
///
/// It focuses the search field; already open, it switches page and takes
/// focus. Under the phone shell the stack opens at `page`, else at its list,
/// and the search field waits for a tap (focusing it would raise the software
/// keyboard).
pub fn open(app: &mut Tern, page: Option<Page>) {
	menus::close(app);
	palette::close(app);
	if super::phone::on(app) {
		app.ui.blur();
		kit::set_stacked(app, true);
		let exit = super::tabbar::active_title(app)
			.unwrap_or_else(|| app.session.current_space().name.clone());
		kit::set_exit(app, &exit);
		match page {
			Some(page) => kit::show(app, page),
			None => kit::list(app),
		}
		kit::focus(app);
		return;
	}
	let page = page
		.or_else(|| app.prefs.kit.page())
		.unwrap_or(Page::General);
	app.ui.blur();
	kit::show(app, page);
	kit::focus_search(app);
}

/// Opens host `id`'s page.
///
/// On the phone Settings › Computers and hosts ›
/// the host (its connection, the failure, Retry now, who you are there and
/// who else is, its actions), elsewhere Settings › Hosts. A connection
/// banner's Details opens it.
pub fn open_host(app: &mut Tern, id: crate::session::hosts::HostId) {
	open(app, Some(Page::Hosts));
	if super::phone::on(app) && app.session.host(id).is_some() {
		app.prefs.host = Some(id);
		app.render();
	}
}

/// Shows host `id`'s page over Hosts (the phone's host rows push it).
fn push_host(app: &mut Tern, id: crate::session::hosts::HostId) {
	app.prefs.host = Some(id);
	app.render();
}

/// Settings' shortcut (⌘, / Ctrl+,): open with focus, it closes the sheet;
/// open without focus, it focuses the sheet; closed, it opens it.
pub fn toggle(app: &mut Tern) {
	if is_open(app) && has_focus(app) {
		close(app);
	} else {
		open(app, None);
	}
}

/// Opens Carly's scheduled task management and reveals its section.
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

/// `.pf`, the sheet's root (the phone shell lays it over the whole window).
pub const fn root(app: &Tern) -> NodeId {
	app.prefs.kit.root()
}

/// Esc: clears the search, else closes the page; `false` while closed.
pub fn escape(app: &mut Tern) -> bool {
	kit::escape(app)
}

/// The sheet's chords while focus is in it: ⌘W closes it, ⌘F searches.
pub fn key(app: &mut Tern, key: &Key, m: Modifiers) -> bool {
	if !has_focus(app) || !m.primary || m.secondary || m.alt || m.shift {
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
	phone::mount(app, root);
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
	if m.primary || m.secondary || m.alt {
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
	app.session.settings.prefs_width = clamp(app, want);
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
	app.session.settings.prefs_width = clamp(app, w0 + x0 - ev.x);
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

/// The sheet's width: the setting, [`clamp`]ed to the panel.
fn width(app: &mut Tern) -> u16 {
	clamp(app, f32::from(app.session.settings.prefs_width))
}

/// `want` px kept within [`MAX_WIDTH`] of the panel, never under
/// [`MIN_PREFS_WIDTH`].
#[expect(
	clippy::cast_possible_truncation,
	clippy::cast_sign_loss,
	reason = "clamped to MIN_PREFS_WIDTH..=u16::MAX"
)]
fn clamp(app: &mut Tern, want: f32) -> u16 {
	let min = f32::from(MIN_PREFS_WIDTH);
	let max = (app.ui.rect(app.regions.panel).w * MAX_WIDTH).clamp(min, f32::from(u16::MAX));
	want.clamp(min, max).round() as u16
}

/// Sets `--tn-sheet` on `<html>`: the sheet's width while open beside the
/// stage, else 0 (the stage takes the whole panel again; the phone shell's
/// sheet covers the window instead).
fn sync_width(app: &mut Tern) {
	let w = if is_open(app) && !super::phone::on(app) {
		width(app)
	} else {
		0
	};
	if app.prefs.width == Some(w) {
		return;
	}
	app.prefs.width = Some(w);
	let html = app.ui.root();
	app.ui
		.style(html)
		.var("--tn-sheet", Length::Px(f32::from(w)));
	// The width the sheet last had: where it fades after closing
	// (`.pf.leaving` in `prefs.css`).
	if w > 0 {
		app.ui
			.style(html)
			.var("--tn-sheet-was", Length::Px(f32::from(w)));
	}
}

/// Sizes the stage around the sheet, rebuilds the sheet when a setting
/// changed elsewhere, then syncs it.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("prefs_sync").entered();
	let stacked = super::phone::on(app);
	kit::set_stacked(app, stacked);
	sync_width(app);
	let open = is_open(app);
	// The font size changed: the document's scroll offset (window px)
	// scales with its content, so the same rows stay in view.
	let zoom = zoom::factor(app);
	let rescroll = (open && app.prefs.zoom > 0.0 && (app.prefs.zoom - zoom).abs() > f32::EPSILON)
		.then(|| scroller(app).map(|s| (s, app.ui.node(s).scroll[1] * zoom / app.prefs.zoom)))
		.flatten();
	app.prefs.zoom = zoom;
	host::sync(app);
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
			"page": page.to_string(),
			"listing": p.kit.listing(),
			"query": p.kit.query(),
			"preview": p.preview.and_then(|i| app.session.themes.get(i)).map(|t| t.name.clone()),
			"prompt_preview": prompt::state(app),
			"look": appearance::state(app),
		}),
	}
}

/// A preferences world command (see `world`).
#[derive(Clone, Debug, PartialEq, Eq, Grammar)]
pub enum Script {
	/// Types the query into the preferences search field, opening the page
	/// first.
	#[op("prefs search {query...}")]
	Search(String),
	/// Previews a theme in the preferences gallery as if hovered.
	#[op("prefs preview {theme}")]
	Preview(String),
	/// Makes the Hosts page read pinned host keys from a copy of the file
	/// instead of Tern's `known_hosts` (forgetting a key leaves the file
	/// as it is).
	#[op("prefs known-hosts {file}")]
	KnownHosts(Fixture),
	/// Closes the preferences page.
	#[op("prefs close")]
	Close,
	/// Opens the preferences page (default: the open one, else General).
	///
	/// Last, so `prefs close` and the others are never read as a page.
	#[op("prefs [{page}]")]
	Open(Option<Page>),
}

impl Script {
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
			Self::KnownHosts(file) => {
				// One copy per command: windows in one process keep theirs.
				static COPIES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
				let n = COPIES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
				let copy =
					std::env::temp_dir().join(format!("tern-known-hosts-{}-{n}", std::process::id()));
				std::fs::copy(file.path(), &copy).map_err(|e| {
					CommandError::Failed(format!("cannot copy {}: {e}", file.path().display()))
				})?;
				app.prefs.known = Some(copy);
				kit::refresh(app);
				app.render();
			},
			Self::Close => close(app),
		}
		Ok(Settle::After(450.0))
	}
}
