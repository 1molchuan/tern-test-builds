//! Kraken as a `stencil-window` [`Doc`]: its window options and hooks.
//!
//! The traffic lights sit in the topbar; the theme follows the system
//! appearance; the repository is re-read on focus and on a slow poll, and
//! auto-fetched on the preferences' interval; losing focus cancels a ref
//! drag. Shell calls that fail (opening or revealing a file, opening a
//! link) become error notes.

use stencil_platform::{Event, Host, Material, Size, WindowOptions};
use stencil_window::{Call, Doc, System, SystemEvent, Wake};

use super::Kraken;
use crate::session::notes::Level;

/// How often a focused window re-reads status (ms).
const POLL_MS: f64 = 2500.0;
/// How often the auto-fetch clock is checked (ms).
const AUTO_FETCH_CHECK_MS: f64 = 30_000.0;

/// The window: a 56 px topbar holding the traffic lights, over HUD
/// vibrancy that the translucent page and panel (`html.glass`) blur the
/// desktop through.
pub fn options() -> WindowOptions {
	WindowOptions {
		title: String::from("Kraken"),
		size: Size { width: 1440.0, height: 900.0 },
		min_size: Size { width: 960.0, height: 600.0 },
		background: stencil_color::Rgba::TRANSPARENT,
		titlebar_height: 56.0,
		traffic_lights_x: 18.0,
		material: Some(Material::Hud),
		..WindowOptions::default()
	}
}

impl Kraken {
	/// Re-reads the active repository every [`POLL_MS`] while focused.
	fn schedule_poll(&mut self) {
		self.ui.after(POLL_MS, |app: &mut Self| {
			if app.focused {
				app.session.refresh();
			}
			app.schedule_poll();
		});
	}

	/// Checks the auto-fetch clocks every [`AUTO_FETCH_CHECK_MS`].
	fn schedule_auto_fetch(&mut self) {
		self.ui.after(AUTO_FETCH_CHECK_MS, |app: &mut Self| {
			app.session.auto_fetch();
			app.render();
			app.schedule_auto_fetch();
		});
	}
}

impl Doc for Kraken {
	fn waker(&mut self, wake: Wake) {
		self.session.waker.set(move || wake());
	}

	fn attached(&mut self, _host: &mut Host) {
		self.schedule_poll();
		self.schedule_auto_fetch();
		self.poll();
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
		match event {
			Event::WindowFocus(focused) => {
				self.focused = *focused;
				if *focused {
					self.session.refresh();
				} else {
					super::refdrag::cancel(self);
				}
				false
			},
			_ => false,
		}
	}

	fn tick(&mut self, now_ms: f64) -> bool {
		super::graph::tick(self);
		let editor = super::editor::tick(self, now_ms);
		let media = super::diff::media::tick(self, now_ms);
		super::terminal::tick(self, now_ms) | editor | media
	}

	fn sync(&mut self, host: &mut Host) {
		super::diff::refit(self);
		if std::mem::take(&mut self.editor.paste)
			&& let Some(text) = host.clipboard_text()
		{
			super::editor::paste(self, &text);
		}
		// Before the window brings the web view in step.
		super::web::sync(self);
		if self.quit {
			host.quit();
		}
	}

	fn system(&mut self) -> Option<&mut System> {
		Some(&mut self.system)
	}

	fn system_event(&mut self, event: &SystemEvent) {
		if let SystemEvent::Dialog { id, result } = event {
			super::editor::dialog(self, *id, result);
			return;
		}
		let SystemEvent::Failed { call, error } = event else {
			return;
		};
		let title = match call {
			Call::OpenPath(_) => "Could not open the file",
			Call::RevealPath(_) => "Could not reveal the file",
			Call::OpenUrl(_) => "Could not open the link",
			_ => "The system refused",
		};
		self
			.session
			.notes
			.push(Level::Error, title, error.to_string());
		self.render();
	}
}
