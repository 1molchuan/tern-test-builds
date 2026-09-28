//! Live smoke test for the native hosts (macOS, Windows): opens the Stencil
//! window, logs every event, resize and fps, and renders nothing. Checks
//! traffic-light placement (macOS), resize callbacks, input delivery and
//! native menus: a menu bar (accelerators, check and radio items that toggle,
//! a disabled item, a submenu, a header, sublabel, tooltip and icon), a
//! right-click context menu, a Dock menu (macOS) and a tray icon with a menu.

use std::sync::Arc;

use stencil_platform::{
	Action, App, Event, FrameTime, Host, Image, Menu, MouseButton, Role, Size, Submenu, SubmenuKind,
	Tray, WindowOptions,
};

/// Counts frames, logs everything the host delivers and keeps the menu
/// state.
struct Smoke {
	/// Frames since `window_start`.
	frames:       u32,
	/// Start of the current one-second fps window.
	window_start: f64,
	/// The "Wrap Lines" checkbox.
	wrap:         bool,
	/// The "Large Text" radio item is on (else "Small Text").
	large:        bool,
}

impl Smoke {
	/// The menu bar for the current state.
	fn menu_bar(&self) -> Menu {
		Menu::new()
			.item(Submenu::app_menu(
				Menu::new().item(Action::new("settings", "Settings…").keys("CmdOrCtrl+,")),
			))
			.submenu(
				"&File",
				Menu::new()
					.item(Action::new("new", "&New").keys("CmdOrCtrl+N"))
					.item(Action::new("open", "&Open…").keys("CmdOrCtrl+O"))
					.item(Action::new("reload", "&Reload").keys("F5"))
					.item(Action::new("palette", "Command &Palette").keys("Ctrl+K"))
					.item(
						Action::new("disabled", "&Unavailable")
							.keys("CmdOrCtrl+U")
							.enabled(false),
					)
					.separator()
					.submenu(
						"Open &Recent",
						Menu::new()
							.item(Action::new("recent-1", "notes.md"))
							.item(Action::new("recent-2", "plan.md")),
					)
					.separator()
					.role(Role::Close),
			)
			.item(Submenu::edit_menu())
			.submenu(
				"&View",
				Menu::new()
					.item(
						Action::new("wrap", "&Wrap Lines")
							.keys("CmdOrCtrl+Alt+W")
							.checked(self.wrap),
					)
					.header("Text Size")
					.item(Action::new("small", "&Small Text").radio(!self.large))
					.item(Action::new("large", "&Large Text").radio(self.large))
					.separator()
					.item(
						Action::new("zoom-reset", "&Actual Size")
							.keys("CmdOrCtrl+0")
							.sublabel("Resets the zoom to 100%")
							.tooltip("Shows the canvas at its actual size"),
					)
					.item(Action::new("starred", "S&tarred").icon(star()))
					.separator()
					.role(Role::ToggleFullScreen),
			)
			.item(Submenu::window_menu())
			.item(
				Submenu::new("&Help", Menu::new().item(Action::new("docs", "Stencil &Help")))
					.kind(SubmenuKind::Help),
			)
	}

	/// The right-click menu.
	fn context_menu(&self) -> Menu {
		Menu::new()
			.item(Action::new("ctx-inspect", "&Inspect").keys("CmdOrCtrl+I"))
			.item(Action::new("ctx-wrap", "&Wrap Lines").checked(self.wrap))
			.separator()
			.role(Role::Copy)
			.role(Role::Paste)
			.separator()
			.submenu("&More", Menu::new().item(Action::new("ctx-more", "&Nested Item")))
	}

	/// Handles a chosen menu action.
	fn menu(&mut self, host: &mut Host, id: &str) {
		match id {
			"wrap" | "ctx-wrap" => self.wrap = !self.wrap,
			"small" => self.large = false,
			"large" => self.large = true,
			_ => return,
		}
		host.set_menu(Some(&self.menu_bar()));
	}
}

/// A 16 pt (@2x) template star for menu items and the tray.
fn star() -> Image {
	const SIZE: u32 = 32;
	let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
	let center = f64::from(SIZE) / 2.0;
	for y in 0..SIZE {
		for x in 0..SIZE {
			let dx = f64::from(x) + 0.5 - center;
			let dy = f64::from(y) + 0.5 - center;
			let angle = dy.atan2(dx);
			let radius = (dx * dx + dy * dy).sqrt();
			// Five points: the radius swings between 6 and 15 px.
			let edge = 10.5 + 4.5 * (angle * 5.0 - std::f64::consts::FRAC_PI_2).cos();
			if radius <= edge {
				let i = ((y * SIZE + x) * 4) as usize;
				rgba[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
			}
		}
	}
	Image {
		width:    SIZE,
		height:   SIZE,
		scale:    2.0,
		rgba:     Arc::from(rgba),
		template: true,
	}
}

impl App for Smoke {
	fn attached(&mut self, host: &mut Host) {
		self.window_start = host.now();
		eprintln!(
			"attached: size {:?} scale {} inset {} dark {} reduce_motion {}",
			host.size(),
			host.scale(),
			host.traffic_lights_inset(),
			host.dark_appearance(),
			host.reduce_motion()
		);
		host.set_menu(Some(&self.menu_bar()));
		host.set_dock_menu(Some(
			&Menu::new()
				.item(Action::new("dock-new", "New Window"))
				.item(Action::new("dock-wrap", "Wrap Lines").checked(self.wrap)),
		));
		host.set_tray(Some(&Tray {
			icon:    Some(star()),
			title:   Some(String::from("Stencil")),
			tooltip: Some(String::from("Stencil smoke test")),
			menu:    Some(
				Menu::new()
					.item(Action::new("tray-show", "Show Window"))
					.separator()
					.role(Role::Quit),
			),
		}));
	}

	fn resized(&mut self, host: &mut Host, size: Size, scale: f64) {
		eprintln!(
			"resized: {}x{} @{scale} live {} fullscreen {} inset {}",
			size.width,
			size.height,
			host.live_resizing(),
			host.is_fullscreen(),
			host.traffic_lights_inset()
		);
	}

	fn frame(&mut self, _host: &mut Host, time: FrameTime) {
		self.frames += 1;
		let elapsed = time.now - self.window_start;
		if elapsed >= 1.0 {
			eprintln!("fps: {:.1}", f64::from(self.frames) / elapsed);
			self.frames = 0;
			self.window_start = time.now;
		}
	}

	fn event(&mut self, host: &mut Host, event: Event) -> bool {
		eprintln!("event: {event:?}");
		match event {
			Event::Menu(id) => {
				self.menu(host, &id);
				return true;
			},
			Event::PointerDown { pos, button: MouseButton::Right, .. } => {
				host.popup_menu(&self.context_menu(), pos);
				return true;
			},
			_ => {},
		}
		host.request_frame();
		false
	}
}

fn main() {
	let options = WindowOptions {
		title: String::from("Stencil"),
		size: Size { width: 1440.0, height: 900.0 },
		min_size: Size { width: 900.0, height: 600.0 },
		background: [239.0 / 255.0, 239.0 / 255.0, 236.0 / 255.0, 1.0],
		titlebar_height: 56.0,
		traffic_lights_x: 18.0,
		..WindowOptions::default()
	};
	stencil_platform::run(options, Smoke {
		frames:       0,
		window_start: 0.0,
		wrap:         true,
		large:        false,
	});
}
