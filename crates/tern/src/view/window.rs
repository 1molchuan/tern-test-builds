//! Tern as a `stencil-window` [`Doc`]: its window options and hooks.
//!
//! The traffic lights sit in the tab bar, re-centred for each layout's bar
//! ([`tabbar::titlebar_height`]); the theme follows the system
//! appearance (unless pinned); terminal output wakes the window, which
//! parses it on the UI thread ([`Tern::poll`]).
//!
//! Launch stays off the shells' clock: the window's wake is held
//! ([`Launch`]) until the first frame is drawn, and only then does the
//! session get it and start its panes' programs (spawning a shell per
//! pane of a restored session would otherwise delay the first frame). The
//! first frame never waits for a shell's output or its scrollback.
//!
//! On Linux every tab is a window of its own ([`super::tabwindows`]).

use stencil_platform::{
	Accelerator, Action, Backdrop, Chrome, Event, Host, Material, Menu, Role, Size, Submenu,
	WindowOptions,
};
use stencil_ui::{InputEvent, Ui};
use stencil_window::{
	Call, Doc, Menus, RenderOptions, System, SystemEvent, Wake, WebCalls, WebReport,
};

use super::{Tern, commands::Command, fps, peek, stage, tabbar};
use crate::settings;

/// The menu bar's Settings… item.
const SETTINGS_ITEM: &str = "settings";
/// The app menu's Check for Updates… / Restart to Update item.
const UPDATE_ITEM: &str = "update";
/// The View menu's Files item (⌃⌘E).
const FILES_ITEM: &str = "view.files";
/// The View menu's Reveal Active File item.
const REVEAL_ITEM: &str = "view.reveal-active-file";
/// The File menu's New Note item (⌥⌘N).
const NEW_NOTE_ITEM: &str = "file.new-note";

/// The window's wake, held until the first frame is up.
#[derive(Default)]
pub struct Launch {
	/// The wake the session gets after the first frame.
	wake:   Option<Wake>,
	/// Frames begun since the wake arrived.
	frames: u8,
}

/// The window: a tab bar holding the traffic lights, over HUD
/// vibrancy that the translucent page and panel (`html.glass`) blur the
/// desktop through.
///
/// The Clear material swaps the vibrancy for a plain blur ([`backdrop`]).
pub fn options() -> WindowOptions {
	WindowOptions {
		title: String::from("Tern"),
		size: Size { width: 1280.0, height: 800.0 },
		min_size: Size { width: 720.0, height: 440.0 },
		background: stencil_color::Rgba::TRANSPARENT,
		titlebar_height: 56.0,
		traffic_lights_x: 18.0,
		// An iOS window has no desktop behind it. Elsewhere the material is
		// macOS's vibrancy, Windows' Acrylic, or on Linux a translucent
		// surface the compositor blurs where it can.
		material: (!cfg!(target_os = "ios")).then_some(Material::Hud),
		// The tab bar is the title bar everywhere: Linux and Windows get
		// Tern's own window controls ([`super::csd`]).
		chrome: Chrome::Client,
		..WindowOptions::default()
	}
}

/// The keys above the iOS software keyboard: what a shell needs that a
/// phone keyboard lacks.
#[cfg(target_os = "ios")]
fn key_row() -> Vec<stencil_platform::RowKey> {
	use stencil_platform::{Key, RowKey};
	let key = |label: &str, key| RowKey::Key { label: label.to_owned(), key };
	vec![
		key("esc", Key::Escape),
		key("tab", Key::Tab),
		RowKey::Control,
		key("←", Key::Left),
		key("↓", Key::Down),
		key("↑", Key::Up),
		key("→", Key::Right),
		RowKey::Text(String::from("|")),
		RowKey::Text(String::from("~")),
	]
}

/// What the window shows behind its content for the settings: the
/// vibrancy, or for [`settings::Material::Clear`] the desktop blurred by
/// [`Settings::blur`](settings::Settings::blur).
fn backdrop(s: &settings::Settings) -> Backdrop {
	match s.material {
		settings::Material::Clear => Backdrop::Blur(u32::from(s.blur)),
		settings::Material::Glass | settings::Material::Solid => Backdrop::Material,
	}
}

/// The macOS menu bar (elsewhere none: its keys are `keys`'s).
///
/// The platform's standard one with Check for Updates… (Restart to Update
/// while a build is pending) and Settings… in the app menu. Items show
/// their command's chord in the keymap. The View menu's Files item reads
/// Hide Files, checked, while the pane shows.
pub fn menu_bar(app: &Tern) -> Option<Menu> {
	let files = super::files::is_open(app);
	cfg!(target_os = "macos").then(|| {
		let settings =
			with_keys(Action::new(SETTINGS_ITEM, Command::Preferences.label()), Command::Preferences);
		let app_menu = update_item(app).map_or_else(Menu::new, |update| Menu::new().item(update));
		Menu::new()
			.item(Submenu::app_menu(app_menu.item(settings)))
			.submenu(
				"&File",
				Menu::new()
					.item(with_keys(Action::new(NEW_NOTE_ITEM, "New Note"), Command::NewNote))
					.separator()
					.role(Role::Close),
			)
			.item(Submenu::edit_menu())
			.submenu(
				"&View",
				Menu::new()
					.item(
						with_keys(
							Action::new(FILES_ITEM, super::files::toggle_label(files)),
							Command::Files,
						)
						.checked(files),
					)
					.item(Action::new(REVEAL_ITEM, "Reveal Active File"))
					.separator()
					.role(Role::ToggleFullScreen),
			)
			.item(Submenu::window_menu())
	})
}

/// The app menu's Check for Updates… item, reading Restart to Update while
/// a build is pending; none where the window doesn't update.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
fn update_item(app: &Tern) -> Option<Action> {
	let label = if super::update::pending(app).is_some() {
		"Restart to Update"
	} else {
		"Check for Updates…"
	};
	super::update::applies(app).then(|| Action::new(UPDATE_ITEM, label))
}

/// The web client and iOS don't update themselves.
#[cfg(any(target_arch = "wasm32", target_os = "ios"))]
const fn update_item(_app: &Tern) -> Option<Action> {
	None
}

/// Menu item `item` with `command`'s first chord in the keymap, when it has
/// one a menu can show (a single chord: menus show no sequences).
fn with_keys(item: Action, command: Command) -> Action {
	let keymap = super::keymap::current();
	let accelerator = keymap
		.keys(&super::keymap::Action::Run(command))
		.find_map(|keys| match keys {
			[chord] => Some(chord),
			_ => None,
		})
		.and_then(|chord| chord.to_string().parse::<Accelerator>().ok());
	match accelerator {
		Some(accelerator) => item.accelerator(accelerator),
		None => item,
	}
}

impl Doc for Tern {
	fn menus(&mut self) -> Option<&mut Menus> {
		Some(&mut self.bar)
	}

	fn render_options(&mut self) -> RenderOptions {
		self.session.settings.render_options()
	}

	fn menu_closed(&mut self) {
		// A context menu took the keys: they return to the focused block.
		super::stage::focus_grid(self);
	}

	fn menu_action(&mut self, id: &str) {
		// The closed-beta gate keeps the window's commands out of reach.
		if super::gate::is_shown(self) {
			return;
		}
		if id == SETTINGS_ITEM {
			Command::Preferences.run(self);
		} else if id == UPDATE_ITEM {
			if Command::RestartToUpdate.available(self) {
				Command::RestartToUpdate.run(self);
			} else {
				Command::CheckForUpdates.run(self);
			}
		} else if id == FILES_ITEM {
			Command::Files.run(self);
		} else if id == REVEAL_ITEM {
			Command::RevealActiveFile.run(self);
		} else if id == NEW_NOTE_ITEM {
			Command::NewNote.run(self);
		} else if id.starts_with("files.") {
			super::files::menu::action(self, id);
		} else {
			super::file::menu_action(self, id);
		}
	}

	#[cfg(target_os = "ios")]
	fn attached(&mut self, host: &mut Host) {
		host.set_key_row(Some(key_row()));
	}

	#[cfg(target_os = "linux")]
	fn attached(&mut self, host: &mut Host) {
		super::tabwindows::attached(self, host);
	}

	fn waker(&mut self, wake: Wake) {
		self.files.set_wake(wake.clone());
		#[cfg(not(target_arch = "wasm32"))]
		self.picture.set_wake(wake.clone());
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
		{
			super::gate::attach(self, wake.clone());
			super::update::start(self, wake.clone());
		}
		self.launch = Launch { wake: Some(wake), frames: 0 };
	}

	fn appearance(&mut self, dark: bool) {
		self.dark = dark;
		self.render();
	}

	fn refresh(&mut self) {
		self.poll();
	}

	fn host_event(&mut self, _host: &mut Host, event: &Event) -> bool {
		// Closing a Linux tab window closes its tab.
		#[cfg(target_os = "linux")]
		if matches!(event, Event::CloseRequested) {
			super::tabwindows::close_requested(self);
			return false;
		}
		if let Event::WindowFocus(focused) = event {
			self.session.set_window_focused(*focused);
			if *focused {
				// The focused pane is in sight again: its inbox entries go.
				self.session.seen();
				crate::filetree::refresh_status(&self.session);
				self.render();
			} else {
				// ⌥'s release goes to whichever window has focus now.
				tabbar::show_numbers(self, false);
				super::termlinks::modifiers(self, stencil_ui::Modifiers::default());
				super::file::window_blurred(self);
			}
		}
		false
	}

	fn tick(&mut self, now_ms: f64) -> bool {
		let launching = self.launch.wake.is_some();
		if launching {
			// The first frame is this one's predecessor: start the shells.
			self.launch.frames += 1;
			if self.launch.frames > 1
				&& let Some(wake) = self.launch.wake.take()
			{
				self.session.set_wake(wake);
				self.render();
			}
		}
		fps::tick(self);
		tabbar::follow(self);
		let stage = stage::tick(self);
		let pip = super::pip::tick(self);
		let peek = peek::tick(self, now_ms);
		let files = super::files::rows::tick(self);
		stage || pip || peek || files || launching
	}

	fn sync(&mut self, host: &mut Host) {
		let layout = self.session.settings.layout;
		if self.lights != Some(layout) {
			self.lights = Some(layout);
			host.set_titlebar_height(tabbar::titlebar_height(layout));
		}
		let backdrop = backdrop(&self.session.settings);
		if self.backdrop != Some(backdrop) {
			self.backdrop = Some(backdrop);
			host.set_backdrop(backdrop);
		}
		// The window opens at the size the saved structure kept, and the
		// structure keeps its size for the next launch (a browser tab's
		// page size is no window's).
		#[cfg(not(target_arch = "wasm32"))]
		{
			if let Some((width, height)) = self.session.take_open_size() {
				host.set_content_size(Size { width, height });
			}
			let size = host.size();
			if self.session.set_window_size(size.width, size.height) {
				self.session.publish();
			}
		}
		if std::mem::take(&mut self.tree.ops.paste_pending) {
			super::files::ops::paste_clipboard(self, host.clipboard());
		}
		if let Some(to) = self.paste.take()
			&& let Some(text) = host.clipboard_text()
		{
			match to {
				super::Paste::Pane => {
					if !super::composer::insert(self, &text) {
						self.session.paste(&text);
					}
				},
				super::Paste::Text => {
					Ui::handle_input(self, |app| &mut app.ui, InputEvent::Paste(text));
				},
			}
			self.render();
		}
		#[cfg(not(target_arch = "wasm32"))]
		super::daemon::ask(self);
		// Before the window brings the web views in step.
		super::browser::sync(self);
		super::automation::sync(self, host);
		#[cfg(any(target_os = "linux", windows))]
		if super::csd::apply(self, host) {
			return;
		}
		#[cfg(target_os = "linux")]
		super::tabwindows::sync(self, host);
		if self.quit {
			super::file::quit(self);
			crate::filetree::save_state(&mut self.session);
			if !self.session.files.headless {
				self.session.files.store.flush_due(true);
				#[cfg(not(any(target_arch = "wasm32", target_os = "ios")))]
				super::update::quitting(self);
			}
			host.quit();
		}
	}

	fn system(&mut self) -> Option<&mut System> {
		Some(&mut self.system)
	}

	fn web_calls(&mut self) -> Option<&mut WebCalls> {
		Some(self.automation.web_calls())
	}

	fn web_report(&mut self, node: stencil_ui::NodeId, report: WebReport) {
		super::automation::report(self, node, report);
	}

	fn system_event(&mut self, event: &SystemEvent) {
		match event {
			SystemEvent::Dialog { id, result } => {
				#[cfg(target_os = "macos")]
				if super::relocate::dialog(self, *id, result) {
					return;
				}
				#[cfg(not(target_arch = "wasm32"))]
				if super::daemon::dialog(self, *id, result) {
					return;
				}
				if !super::files::dialog(self, *id, result) {
					super::file::dialog(self, *id, result);
				}
				return;
			},
			SystemEvent::OpenFiles(paths) => {
				super::file::open_files(self, paths);
				return;
			},
			_ => {},
		}
		let SystemEvent::Failed { call, error } = event else {
			return;
		};
		let title = match call {
			Call::OpenPath(_) => "Could not open the file",
			Call::OpenUrl(_) => "Could not open the link",
			_ => "The system refused",
		};
		stencil_kit::toast_level(
			&mut self.ui,
			stencil_kit::ToastLevel::Error,
			title,
			&error.to_string(),
		);
	}
}
