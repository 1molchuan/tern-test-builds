//! Tern as a `stencil-window` [`Doc`]: its window options and hooks.
//!
//! The traffic lights sit in the topbar, re-centred for each layout's bar
//! ([`tabbar::titlebar_height`]); the theme follows the system
//! appearance (unless pinned); terminal output wakes the window, which
//! parses it on the UI thread ([`Tern::poll`]).

use stencil_platform::{Event, Host, Material, Size, WindowOptions};
use stencil_window::{Call, Doc, System, SystemEvent, Wake};

use super::{Tern, stage, tabbar};

/// The window: a 56 px topbar holding the traffic lights, over HUD
/// vibrancy that the translucent page and panel (`html.glass`) blur the
/// desktop through.
pub fn options() -> WindowOptions {
	WindowOptions {
		title: String::from("Tern"),
		size: Size { width: 1280.0, height: 800.0 },
		min_size: Size { width: 720.0, height: 440.0 },
		background: stencil_color::Rgba::TRANSPARENT,
		titlebar_height: 56.0,
		traffic_lights_x: 18.0,
		material: Some(Material::Hud),
		..WindowOptions::default()
	}
}

impl Doc for Tern {
	fn waker(&mut self, wake: Wake) {
		self.session.set_wake(wake);
		self.render();
	}

	fn appearance(&mut self, dark: bool) {
		self.dark = dark;
		self.render();
	}

	fn refresh(&mut self) {
		self.poll();
	}

	fn host_event(&mut self, _host: &mut Host, event: &Event) -> bool {
		if let Event::WindowFocus(focused) = event {
			self.session.window_focused = *focused;
			if *focused {
				self.render();
			}
		}
		false
	}

	fn tick(&mut self, _now_ms: f64) -> bool {
		stage::tick(self)
	}

	fn sync(&mut self, host: &mut Host) {
		let layout = self.session.settings.layout;
		if self.lights != Some(layout) {
			self.lights = Some(layout);
			host.set_titlebar_height(tabbar::titlebar_height(layout));
		}
		if std::mem::take(&mut self.paste)
			&& let Some(text) = host.clipboard_text()
		{
			self.session.paste(&text);
			self.render();
		}
		if self.quit {
			host.quit();
		}
	}

	fn system(&mut self) -> Option<&mut System> {
		Some(&mut self.system)
	}

	fn system_event(&mut self, event: &SystemEvent) {
		let SystemEvent::Failed { call, error } = event else {
			return;
		};
		let title = match call {
			Call::OpenPath(_) => "Could not open the file",
			Call::OpenUrl(_) => "Could not open the link",
			_ => "The system refused",
		};
		stencil_kit::toast_level(&mut self.ui, stencil_kit::ToastLevel::Error, title, &error.to_string());
	}
}
