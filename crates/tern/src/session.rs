//! Tern's state: tabs of split panes, each pane a program on a
//! pseudoterminal.
//!
//! The session owns every [`Pane`] (its [`Terminal`], what shell integration
//! reported — working directory, running and last command — and unseen
//! alerts) and every [`Tab`] (a split tree over pane ids, the focused pane,
//! zoom). Views never mutate it from background results: terminals queue
//! output on their reader threads and wake the window; [`Session::poll`]
//! parses it on the UI thread, answers the program's requests and turns its
//! events into state, alerts and toasts.
//!
//! Panes created before the window's wake exists (the first tab at boot)
//! start once [`Session::set_wake`] provides it.

use std::{
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use stencil_kit::ToastLevel;
use stencil_term::{
	ClipboardTarget, Event, PermissionAnswer, ProgressState, ShellIntegration, SpawnOptions, Terminal,
};
use stencil_window::Wake;

use crate::{
	layout::{Axis, Dir, Node},
	profile,
	settings::{Layout, Settings},
};

/// A command running at least this long is announced when it finishes
/// while its pane is out of sight.
const LONG_COMMAND: Duration = Duration::from_secs(5);
/// How far one keyboard resize step moves a divider (fraction of the
/// split's area).
pub const RESIZE_STEP: f32 = 0.05;
/// Clears the screen and scrollback when fed to a screen (ED 2, ED 3, home).
const CLEAR: &[u8] = b"\x1b[H\x1b[2J\x1b[3J";

/// How far to move a pane's view through its scrollback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
	/// Lines (positive: back into history).
	Lines(i32),
	/// Pages of the screen's height less a line (positive: back).
	Pages(i32),
	/// The oldest line.
	Top,
	/// The live screen.
	Bottom,
}

/// A command the shell reported started (OSC 133;C).
#[derive(Clone, Debug)]
pub struct Running {
	/// The command line (empty when the shell sent none).
	pub line:    String,
	/// When it started.
	pub started: Instant,
}

/// A command the shell reported finished (OSC 133;D).
#[derive(Clone, Debug)]
pub struct Finished {
	/// The command line.
	pub line:   String,
	/// Its exit status.
	pub status: i32,
	/// How long it ran.
	pub took:   Duration,
}

/// Something a pane did while nobody was looking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alert {
	/// It rang the bell.
	Bell,
	/// A long command finished with this status.
	Done(i32),
}

/// One program on a pseudoterminal.
pub struct Pane {
	/// Stable id (the view's grid key).
	pub id:       u64,
	/// The program, `None` before it starts, after it exits or when it
	/// could not start.
	pub term:     Option<Terminal>,
	/// The working directory: where it started, then what the shell reports
	/// (OSC 7).
	pub cwd:      PathBuf,
	/// The title the program set (OSC 0/2), empty when none.
	pub title:    String,
	/// The command running now.
	pub running:  Option<Running>,
	/// The last command that finished.
	pub last:     Option<Finished>,
	/// The program exited with this status (the pane stays to show it).
	pub exited:   Option<i32>,
	/// Why the program could not start.
	pub error:    Option<String>,
	/// An unseen bell or finished command.
	pub alert:    Option<Alert>,
	/// Bells rung so far (the view flashes when it grows).
	pub bells:    u32,
	/// Progress the program reported (OSC 9;4): state and percent.
	pub progress: Option<(ProgressState, u8)>,
}

impl Pane {
	/// A pane about to start in `cwd`.
	const fn new(id: u64, cwd: PathBuf) -> Self {
		Self {
			id,
			term: None,
			cwd,
			title: String::new(),
			running: None,
			last: None,
			exited: None,
			error: None,
			alert: None,
			bells: 0,
			progress: None,
		}
	}

	/// The title the program set, unless it only restates the working
	/// directory (a shell's `user@host:~/dir`), which the crumbs already show.
	pub fn title(&self) -> Option<&str> {
		let title = self.title.trim();
		(!title.is_empty() && !echoes_dir(title, &self.cwd)).then_some(title)
	}

	/// What to call the pane: the program's [`title`](Self::title), else the
	/// running command, else the working directory's name.
	pub fn label(&self) -> String {
		if let Some(title) = self.title() {
			return title.to_owned();
		}
		if let Some(run) = self.running.as_ref().filter(|r| !r.line.is_empty()) {
			return run.line.clone();
		}
		dir_name(&self.cwd)
	}

	/// Whether a program runs (or is about to start) in the pane.
	pub const fn alive(&self) -> bool {
		self.exited.is_none() && self.error.is_none()
	}

	/// Whether the program wants to be waited on: it started and holds no
	/// prompt yet (tests and scenarios).
	pub fn at_prompt(&self) -> bool {
		self.term.as_ref().is_some_and(|t| {
			let screen = t.screen();
			screen
				.cursor()
				.is_some_and(|(row, col)| col > 0 && !screen.runs(row).is_empty())
		})
	}
}

/// A tab: panes in a split tree.
#[derive(Clone, Debug)]
pub struct Tab {
	/// Stable id.
	pub id:     u64,
	/// The name the user gave it.
	pub name:   Option<String>,
	/// The split tree.
	pub root:   Node,
	/// The focused pane.
	pub focus:  u64,
	/// The focused pane fills the tab.
	pub zoomed: bool,
}

impl Tab {
	/// The panes drawn: all of them, or only the focused one while zoomed.
	pub fn visible(&self) -> Vec<u64> {
		if self.zoomed { vec![self.focus] } else { self.root.leaves() }
	}
}

/// A toast the view shows next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
	/// Kind.
	pub level: ToastLevel,
	/// Headline.
	pub text:  String,
	/// Detail (mono).
	pub sub:   String,
}

/// Everything Tern shows.
pub struct Session {
	/// Open tabs (may be empty: the panel shows the empty state).
	pub tabs:           Vec<Tab>,
	/// The active tab's index (meaningless while `tabs` is empty).
	pub active:         usize,
	/// Every pane of every tab.
	pub panes:          Vec<Pane>,
	/// Preferences.
	pub settings:       Settings,
	/// Toasts to show, oldest first.
	pub toasts:         Vec<Toast>,
	/// Text a program copied (OSC 52) for the view to put on the clipboard.
	pub clipboard:      Option<String>,
	/// The window has key focus.
	pub window_focused: bool,
	/// The dark theme applies (programs get its colours).
	dark:               bool,
	/// Bumped on every change views render.
	pub version:        u64,
	/// Settings stay in memory (headless sessions).
	ephemeral:          bool,
	/// The next pane, split or tab id.
	next:               u64,
	/// Wakes the window when a terminal has output.
	wake:               Option<Wake>,
	/// Where tabs start when no pane has a directory to inherit.
	home:               PathBuf,
}

impl Session {
	/// A session with one tab starting in `dir` (its shell starts with
	/// [`Self::set_wake`]). `ephemeral`: never save settings.
	pub fn new(settings: Settings, dir: PathBuf, ephemeral: bool) -> Self {
		let mut session = Self {
			tabs: Vec::new(),
			active: 0,
			panes: Vec::new(),
			settings,
			toasts: Vec::new(),
			clipboard: None,
			window_focused: true,
			dark: false,
			version: 0,
			ephemeral,
			next: 1,
			wake: None,
			home: dir,
		};
		session.new_tab();
		session
	}

	/// Routes terminal output wakes to `wake` and starts every pane waiting
	/// for it.
	pub fn set_wake(&mut self, wake: Wake) {
		self.wake = Some(wake);
		let waiting: Vec<u64> = self
			.panes
			.iter()
			.filter(|p| p.term.is_none() && p.alive())
			.map(|p| p.id)
			.collect();
		for id in waiting {
			self.start(id);
		}
	}

	/// A fresh id.
	const fn id(&mut self) -> u64 {
		let id = self.next;
		self.next += 1;
		id
	}

	/// Marks a change for the views.
	const fn touch(&mut self) {
		self.version += 1;
	}

	// ------------------------------------------------------------- lookups

	/// The active tab.
	pub fn tab(&self) -> Option<&Tab> {
		self.tabs.get(self.active)
	}

	/// The active tab, mutably.
	fn tab_mut(&mut self) -> Option<&mut Tab> {
		self.tabs.get_mut(self.active)
	}

	/// Pane `id`.
	pub fn pane(&self, id: u64) -> Option<&Pane> {
		self.panes.iter().find(|p| p.id == id)
	}

	/// Pane `id`, mutably.
	pub fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
		self.panes.iter_mut().find(|p| p.id == id)
	}

	/// The active tab's focused pane.
	pub fn focused(&self) -> Option<&Pane> {
		self.tab().and_then(|t| self.pane(t.focus))
	}

	/// The active tab's focused pane id.
	pub fn focus_id(&self) -> Option<u64> {
		self.tab().map(|t| t.focus)
	}

	/// The index of the tab holding pane `id`.
	fn tab_of(&self, id: u64) -> Option<usize> {
		self.tabs.iter().position(|t| t.root.contains(id))
	}

	/// What to call tab `tab`: its name, else its focused pane's label.
	pub fn tab_title(&self, tab: &Tab) -> String {
		tab.name
			.clone()
			.or_else(|| self.pane(tab.focus).map(Pane::label))
			.unwrap_or_default()
	}

	/// The first unseen alert among tab `tab`'s panes.
	pub fn tab_alert(&self, tab: &Tab) -> Option<Alert> {
		tab.root
			.leaves()
			.iter()
			.find_map(|&id| self.pane(id).and_then(|p| p.alert))
	}

	/// Whether a command runs in any of tab `tab`'s panes.
	pub fn tab_busy(&self, tab: &Tab) -> bool {
		tab.root
			.leaves()
			.iter()
			.any(|&id| self.pane(id).is_some_and(|p| p.running.is_some()))
	}

	/// Where a new pane starts: the focused pane's directory, else home.
	fn start_dir(&self) -> PathBuf {
		self.focused()
			.map_or_else(|| self.home.clone(), |p| p.cwd.clone())
	}

	// ------------------------------------------------------------- panes

	/// Adds a pane in `cwd` and starts its shell (once the wake exists).
	fn add_pane(&mut self, cwd: PathBuf) -> u64 {
		let id = self.id();
		self.panes.push(Pane::new(id, cwd));
		if self.wake.is_some() {
			self.start(id);
		}
		id
	}

	/// Starts pane `id`'s shell in its directory.
	fn start(&mut self, id: u64) {
		let Some(wake) = self.wake.clone() else {
			return;
		};
		let dark = self.dark;
		let Some(pane) = self.pane_mut(id) else {
			return;
		};
		let cwd = if pane.cwd.is_dir() { pane.cwd.clone() } else { home_dir() };
		let (program, args) = profile::SHELL;
		let options = SpawnOptions {
			program,
			args,
			cwd: &cwd,
			cols: 80,
			rows: 24,
			config: profile::config(dark),
			shell_integration: ShellIntegration::Enabled,
		};
		match Terminal::spawn_with(options, move || wake()) {
			Ok(term) => {
				pane.term = Some(term);
				pane.error = None;
			},
			Err(error) => {
				let text = error.to_string();
				pane.error = Some(text.clone());
				self.toasts.push(Toast {
					level: ToastLevel::Error,
					text:  String::from("Could not start the shell"),
					sub:   text,
				});
			},
		}
	}

	/// Opens a tab with one pane, in the focused pane's directory.
	pub fn new_tab(&mut self) {
		let cwd = self.start_dir();
		let pane = self.add_pane(cwd);
		let id = self.id();
		self.tabs.push(Tab { id, name: None, root: Node::Leaf(pane), focus: pane, zoomed: false });
		self.active = self.tabs.len() - 1;
		self.touch();
	}

	/// Splits the focused pane along `axis`; the new pane (in the same
	/// directory) takes focus.
	pub fn split(&mut self, axis: Axis) {
		let Some(focus) = self.focus_id() else {
			self.new_tab();
			return;
		};
		let cwd = self.start_dir();
		let pane = self.add_pane(cwd);
		let split = self.id();
		if let Some(tab) = self.tab_mut() {
			tab.root.split(focus, pane, split, axis);
			tab.focus = pane;
			tab.zoomed = false;
		}
		self.touch();
	}

	/// Closes pane `id` (its program ends): the previous pane in reading
	/// order takes focus; the last pane closes its tab.
	pub fn close_pane(&mut self, id: u64) {
		let Some(at) = self.tab_of(id) else {
			return;
		};
		let tab = &mut self.tabs[at];
		if tab.root == Node::Leaf(id) {
			self.close_tab(at);
			return;
		}
		let previous = tab.root.cycle(id, -1);
		tab.root.remove(id);
		if tab.focus == id {
			tab.focus = previous.unwrap_or(id);
			tab.zoomed = false;
		}
		self.panes.retain(|p| p.id != id);
		self.touch();
	}

	/// Closes the focused pane.
	pub fn close_focused(&mut self) {
		if let Some(id) = self.focus_id() {
			self.close_pane(id);
		}
	}

	/// Closes tab `index` and ends its programs.
	pub fn close_tab(&mut self, index: usize) {
		if index >= self.tabs.len() {
			return;
		}
		let tab = self.tabs.remove(index);
		let ids = tab.root.leaves();
		self.panes.retain(|p| !ids.contains(&p.id));
		if self.active > index || self.active >= self.tabs.len() {
			self.active = self.active.saturating_sub(1);
		}
		self.touch();
	}

	/// Restarts pane `id`'s program in its directory.
	pub fn restart(&mut self, id: u64) {
		let Some(pane) = self.pane_mut(id) else {
			return;
		};
		pane.term = None;
		pane.exited = None;
		pane.error = None;
		pane.running = None;
		pane.progress = None;
		pane.title.clear();
		self.start(id);
		self.touch();
	}

	/// Scrolls the focused pane's view.
	pub fn scroll(&mut self, by: Scroll) {
		let Some(term) = self
			.focus_id()
			.and_then(|id| self.pane_mut(id))
			.and_then(|p| p.term.as_mut())
		else {
			return;
		};
		let page = i32::from(term.screen().rows().saturating_sub(1).max(1));
		term.scroll(match by {
			Scroll::Lines(n) => n,
			Scroll::Pages(n) => n.saturating_mul(page),
			Scroll::Top => i32::MAX,
			Scroll::Bottom => i32::MIN,
		});
		self.touch();
	}

	/// Pastes `text` into the focused pane (bracketed when its program asked).
	pub fn paste(&mut self, text: &str) {
		if let Some(term) = self
			.focus_id()
			.and_then(|id| self.pane_mut(id))
			.and_then(|p| p.term.as_mut())
		{
			term.paste(text);
			self.touch();
		}
	}

	/// Clears pane `id`'s screen and scrollback and has the shell redraw its
	/// prompt (^L).
	pub fn clear(&mut self, id: u64) {
		if let Some(term) = self.pane_mut(id).and_then(|p| p.term.as_mut()) {
			term.respond(|screen| screen.feed(CLEAR));
			term.write(b"\x0c");
			self.touch();
		}
	}

	// ------------------------------------------------------------- focus

	/// Focuses pane `id` (switching to its tab) and marks its alert seen.
	pub fn focus(&mut self, id: u64) {
		let Some(at) = self.tab_of(id) else {
			return;
		};
		self.active = at;
		let tab = &mut self.tabs[at];
		if tab.focus != id {
			tab.zoomed = false;
		}
		tab.focus = id;
		self.seen();
		self.touch();
	}

	/// Clears the focused pane's alert.
	fn seen(&mut self) {
		if let Some(id) = self.focus_id()
			&& let Some(pane) = self.pane_mut(id)
		{
			pane.alert = None;
		}
	}

	/// Moves focus to the pane in direction `dir`; false when there is none.
	pub fn focus_dir(&mut self, dir: Dir) -> bool {
		let next = self
			.tab()
			.and_then(|t| t.root.neighbor(t.focus, dir));
		next.inspect(|&id| self.focus(id)).is_some()
	}

	/// Moves focus `step` panes along in reading order, wrapping.
	pub fn focus_cycle(&mut self, step: isize) {
		if let Some(id) = self
			.tab()
			.and_then(|t| t.root.cycle(t.focus, step))
		{
			self.focus(id);
		}
	}

	/// Moves the focused pane's nearest divider in direction `dir`.
	pub fn resize(&mut self, dir: Dir) {
		if let Some(tab) = self.tab_mut() {
			let focus = tab.focus;
			tab.root.resize(focus, dir, RESIZE_STEP);
		}
		self.touch();
	}

	/// Sets split `split`'s ratio in the active tab.
	pub fn set_ratio(&mut self, split: u64, ratio: f32) {
		if let Some(tab) = self.tab_mut() {
			tab.root.set_ratio(split, ratio);
		}
		self.touch();
	}

	/// Gives the active tab's panes equal shares.
	pub fn equalize(&mut self) {
		if let Some(tab) = self.tab_mut() {
			tab.root.equalize();
		}
		self.touch();
	}

	/// Zooms the focused pane to fill its tab, or back.
	pub fn toggle_zoom(&mut self) {
		if let Some(tab) = self.tab_mut() {
			tab.zoomed = !tab.zoomed && tab.root.leaves().len() > 1;
		}
		self.touch();
	}

	// -------------------------------------------------------------- tabs

	/// Activates tab `index`.
	pub fn select_tab(&mut self, index: usize) {
		if index < self.tabs.len() {
			self.active = index;
			self.seen();
			self.touch();
		}
	}

	/// Activates the tab `step` places along, wrapping.
	pub fn cycle_tab(&mut self, step: isize) {
		let n = self.tabs.len() as isize;
		if n > 0 {
			self.select_tab((self.active as isize + step).rem_euclid(n) as usize);
		}
	}

	/// Moves the active tab `step` places along the tab list, wrapping.
	pub fn move_tab(&mut self, step: isize) {
		let n = self.tabs.len() as isize;
		if n < 2 {
			return;
		}
		let to = (self.active as isize + step).rem_euclid(n) as usize;
		let tab = self.tabs.remove(self.active);
		self.tabs.insert(to, tab);
		self.active = to;
		self.touch();
	}

	/// Names the active tab (`None` or blank: back to its pane's label).
	pub fn rename_tab(&mut self, name: Option<&str>) {
		let name = name.map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
		if let Some(tab) = self.tab_mut() {
			tab.name = name;
		}
		self.touch();
	}

	/// Switches every program to the dark or light theme's colours (they
	/// get a colour-scheme report when they asked for one).
	pub fn set_dark(&mut self, dark: bool) {
		if self.dark == dark {
			return;
		}
		self.dark = dark;
		for term in self.panes.iter_mut().filter_map(|p| p.term.as_mut()) {
			term.respond(|screen| screen.set_theme(profile::theme(dark)));
		}
	}

	// ---------------------------------------------------------- settings

	/// Sets the grid font size (clamped) and saves it.
	pub fn set_font(&mut self, px: u16) {
		let (min, max) = stencil_termview::FONT_RANGE;
		self.settings.font_size = px.clamp(min, max);
		self.save_settings();
	}

	/// Cycles the theme preference and saves it.
	pub fn cycle_theme(&mut self) {
		self.settings.theme = self.settings.theme.next();
		self.save_settings();
	}

	/// Switches the window chrome and saves it.
	pub fn set_layout(&mut self, layout: Layout) {
		self.settings.layout = layout;
		self.save_settings();
	}

	/// Collapses or expands the sidebar and saves it.
	pub fn toggle_sidebar(&mut self) {
		self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
		self.save_settings();
	}

	/// Re-reads the saved settings (a hand-edited `settings.json`).
	pub fn reload_settings(&mut self) {
		if !self.ephemeral {
			self.settings = Settings::load();
		}
		self.touch();
	}

	/// Saves the settings (never for ephemeral sessions); a failure becomes
	/// an error toast.
	pub fn save_settings(&mut self) {
		self.touch();
		if self.ephemeral {
			return;
		}
		if let Err(error) = self.settings.save() {
			self.toasts.push(Toast {
				level: ToastLevel::Error,
				text:  String::from("Could not save settings"),
				sub:   error.to_string(),
			});
		}
	}

	// ------------------------------------------------------------ output

	/// Parses queued output of every pane, handles what the programs asked
	/// for and notices exits; true when anything changed.
	pub fn poll(&mut self) -> bool {
		let visible: Vec<u64> = self.tab().map(Tab::visible).unwrap_or_default();
		let focus = self.window_focused.then(|| self.focus_id()).flatten();
		let mut changed = false;
		let mut exits = Vec::new();
		let mut toasts = Vec::new();
		let mut clipboard = None;
		for pane in &mut self.panes {
			let Some(term) = pane.term.as_mut() else {
				continue;
			};
			term.set_visible(visible.contains(&pane.id));
			changed |= term.pump();
			let events = term.events();
			changed |= !events.is_empty();
			let seen = focus == Some(pane.id);
			for event in events {
				match event {
					Event::Bell => {
						pane.bells += 1;
						if !seen {
							pane.alert = Some(Alert::Bell);
						}
					},
					Event::TitleChanged { title, .. } => pane.title = title,
					Event::CwdChanged { path: Some(path) } => pane.cwd = path,
					Event::CommandStarted { cmdline } => {
						pane.running = Some(Running { line: cmdline, started: Instant::now() });
					},
					Event::CommandFinished { exit_status } => {
						let Some(run) = pane.running.take() else {
							continue;
						};
						let took = run.started.elapsed();
						if took >= LONG_COMMAND && !seen {
							pane.alert = Some(Alert::Done(exit_status));
							toasts.push(finished_toast(&run.line, exit_status, took));
						}
						pane.last = Some(Finished { line: run.line, status: exit_status, took });
					},
					Event::Notification(n) => {
						let (text, sub) =
							if n.title.is_empty() { (n.body, String::new()) } else { (n.title, n.body) };
						toasts.push(Toast { level: ToastLevel::Info, text, sub });
					},
					Event::Progress { state, percent } => {
						pane.progress = (state != ProgressState::Unset).then_some((state, percent));
					},
					Event::ClipboardWrite { target: ClipboardTarget::Clipboard, data } => {
						clipboard = data
							.into_iter()
							.find(|(mime, _)| mime.starts_with("text/plain"))
							.and_then(|(_, bytes)| String::from_utf8(bytes).ok());
					},
					Event::ClipboardRead(request) => {
						term.respond(|s| s.clipboard_read_denied(&request));
					},
					Event::ClipboardPermission(request) => {
						term.respond(|s| s.resolve_clipboard_permission(&request, PermissionAnswer::Deny));
					},
					Event::TransferRequest(request) => {
						term.respond(|s| s.permit_transfer(&request.id, false));
					},
					_ => {},
				}
			}
			if let Some(status) = term.exit_status() {
				pane.term = None;
				pane.running = None;
				pane.title.clear();
				pane.progress = None;
				exits.push((pane.id, status));
				changed = true;
			}
		}
		for (id, status) in exits {
			if status == 0 {
				self.close_pane(id);
			} else if let Some(pane) = self.pane_mut(id) {
				pane.exited = Some(status);
				let place = display_path(&pane.cwd);
				toasts.push(Toast {
					level: ToastLevel::Error,
					text:  format!("Shell exited with {status}"),
					sub:   place,
				});
			}
		}
		if clipboard.is_some() {
			self.clipboard = clipboard;
		}
		self.toasts.extend(toasts);
		if changed {
			self.touch();
		}
		changed
	}
}

/// The toast for a long command that finished out of sight.
fn finished_toast(line: &str, status: i32, took: Duration) -> Toast {
	let name = if line.is_empty() { String::from("Command") } else { format!("“{line}”") };
	let (level, text) = if status == 0 {
		(ToastLevel::Success, format!("{name} finished"))
	} else {
		(ToastLevel::Error, format!("{name} failed"))
	};
	Toast { level, text, sub: format!("exit {status} · {}", duration(took)) }
}

/// A short duration: `850ms`, `12.3s`, `4m 05s`, `1h 02m`.
pub fn duration(d: Duration) -> String {
	let ms = d.as_millis();
	match ms {
		0..1_000 => format!("{ms}ms"),
		1_000..60_000 => format!("{:.1}s", d.as_secs_f64()),
		60_000..3_600_000 => format!("{}m {:02}s", ms / 60_000, ms / 1_000 % 60),
		_ => format!("{}h {:02}m", ms / 3_600_000, ms / 60_000 % 60),
	}
}

/// The user's home directory (the filesystem root without one).
pub fn home_dir() -> PathBuf {
	std::env::var_os("HOME")
		.or_else(|| std::env::var_os("USERPROFILE"))
		.map_or_else(|| PathBuf::from("/"), PathBuf::from)
}

/// `path` with the home directory abbreviated to `~`.
pub fn display_path(path: &Path) -> String {
	let home = home_dir();
	match path.strip_prefix(&home) {
		Ok(rest) if rest.as_os_str().is_empty() => String::from("~"),
		Ok(rest) => format!("~/{}", rest.display()),
		Err(_) => path.display().to_string(),
	}
}

/// Whether a window title only names `dir`: its path (absolute or
/// `~`-abbreviated) or last component, optionally after a shell's
/// `user@host:` prefix.
fn echoes_dir(title: &str, dir: &Path) -> bool {
	let rest = match title.split_once(':') {
		Some((prefix, rest)) if prefix.contains('@') && !prefix.contains(char::is_whitespace) => rest.trim(),
		_ => title,
	};
	rest == display_path(dir) || rest == dir.display().to_string() || rest == dir_name(dir)
}

/// The last component of `path` (`~` for home, `/` for the root).
pub fn dir_name(path: &Path) -> String {
	if path == home_dir() {
		return String::from("~");
	}
	path.file_name()
		.map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A session whose shells never start (no wake).
	fn session() -> Session {
		Session::new(Settings::default(), PathBuf::from("/tmp"), true)
	}

	#[test]
	fn splits_focus_the_new_pane_and_close_back_to_the_previous() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.split(Axis::Row);
		let second = s.focus_id().expect("a pane");
		assert_ne!(first, second);
		s.split(Axis::Column);
		let third = s.focus_id().expect("a pane");
		assert_eq!(s.tab().map(|t| t.root.leaves()), Some(vec![first, second, third]));
		assert!(s.focus_dir(Dir::Left));
		assert_eq!(s.focus_id(), Some(first));
		s.focus(third);
		s.close_focused();
		assert_eq!(s.focus_id(), Some(second));
		assert_eq!(s.panes.len(), 2);
	}

	#[test]
	fn closing_the_last_pane_closes_its_tab_and_keeps_a_valid_active_index() {
		let mut s = session();
		s.new_tab();
		s.new_tab();
		assert_eq!(s.active, 2);
		s.close_focused();
		assert_eq!((s.tabs.len(), s.active), (2, 1));
		s.select_tab(0);
		s.close_focused();
		assert_eq!((s.tabs.len(), s.active), (1, 0));
		s.close_focused();
		assert!(s.tabs.is_empty());
		assert!(s.panes.is_empty());
		assert!(s.focused().is_none());
		// Splitting with nothing open opens a tab instead.
		s.split(Axis::Row);
		assert_eq!(s.tabs.len(), 1);
	}

	#[test]
	fn zoom_needs_several_panes_and_ends_when_focus_moves() {
		let mut s = session();
		s.toggle_zoom();
		assert!(!s.tab().is_some_and(|t| t.zoomed));
		s.split(Axis::Row);
		s.toggle_zoom();
		assert_eq!(s.tab().map(Tab::visible).map(|v| v.len()), Some(1));
		s.focus_cycle(1);
		assert!(!s.tab().is_some_and(|t| t.zoomed));
	}

	#[test]
	fn focusing_a_pane_switches_to_its_tab_and_clears_its_alert() {
		let mut s = session();
		let first = s.focus_id().expect("a pane");
		s.new_tab();
		if let Some(p) = s.pane_mut(first) {
			p.alert = Some(Alert::Bell);
		}
		assert_eq!(s.tabs.first().and_then(|t| s.tab_alert(t)), Some(Alert::Bell));
		s.focus(first);
		assert_eq!(s.active, 0);
		assert_eq!(s.pane(first).and_then(|p| p.alert), None);
	}

	#[test]
	fn moving_a_tab_wraps_and_keeps_it_active() {
		let mut s = session();
		s.new_tab();
		s.new_tab();
		let ids = |s: &Session| s.tabs.iter().map(|t| t.id).collect::<Vec<_>>();
		let before = ids(&s);
		s.move_tab(1);
		assert_eq!(ids(&s), [before[2], before[0], before[1]]);
		assert_eq!(s.active, 0);
		s.move_tab(-1);
		assert_eq!(ids(&s), before);
		assert_eq!(s.active, 2);
	}

	#[test]
	fn tab_titles_prefer_the_name_then_the_pane() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let title = |s: &Session| s.tab().map(|t| s.tab_title(t)).unwrap_or_default();
		assert_eq!(title(&s), "tmp");
		if let Some(p) = s.pane_mut(id) {
			p.title = String::from("vim notes.md");
		}
		assert_eq!(title(&s), "vim notes.md");
		s.rename_tab(Some("  build "));
		assert_eq!(title(&s), "build");
		s.rename_tab(Some(" "));
		assert_eq!(title(&s), "vim notes.md");
	}

	#[test]
	fn shell_titles_that_restate_the_directory_fall_back_to_its_name() {
		let mut s = session();
		let id = s.focus_id().expect("a pane");
		let label = |s: &mut Session, title: &str| {
			let p = s.pane_mut(id).expect("the pane");
			p.title = title.to_owned();
			p.label()
		};
		assert_eq!(label(&mut s, "can@studio:/tmp"), "tmp");
		assert_eq!(label(&mut s, "can@studio: /tmp"), "tmp");
		assert_eq!(label(&mut s, "/tmp"), "tmp");
		assert_eq!(label(&mut s, "tmp"), "tmp");
		assert_eq!(label(&mut s, "can@studio:/tmp/other"), "can@studio:/tmp/other");
		assert_eq!(label(&mut s, "vim: notes.md"), "vim: notes.md");
	}

	#[test]
	fn durations_read_at_every_scale() {
		assert_eq!(duration(Duration::from_millis(850)), "850ms");
		assert_eq!(duration(Duration::from_millis(12_340)), "12.3s");
		assert_eq!(duration(Duration::from_secs(245)), "4m 05s");
		assert_eq!(duration(Duration::from_mins(62)), "1h 02m");
	}
}
