//! The windowed driver: Kraken as a [`Doc`] in a `stencil-window`
//! [`DocWindow`].
//!
//! The traffic lights sit in the topbar; the theme follows the system
//! appearance; the repository is re-read on focus and on a slow poll, and
//! auto-fetched on the preferences' interval.

use std::rc::Rc;

use stencil_platform::{Event, Host, Size, WindowOptions};
use stencil_ui::gfx::Gpu;
use stencil_window::{Doc, DocWindow};

use super::Kraken;

/// How often a focused window re-reads status (ms).
const POLL_MS: f64 = 2500.0;
/// How often the auto-fetch clock is checked (ms).
const AUTO_FETCH_CHECK_MS: f64 = 30_000.0;

/// The window: a 56 px topbar holding the traffic lights, `--page`
/// behind the first frame.
pub fn options() -> WindowOptions {
	WindowOptions {
		title: String::from("Kraken"),
		size: Size { width: 1440.0, height: 900.0 },
		min_size: Size { width: 960.0, height: 600.0 },
		background: [239.0 / 255.0, 239.0 / 255.0, 236.0 / 255.0, 1.0],
		titlebar_height: 56.0,
		traffic_lights_x: 18.0,
		..WindowOptions::default()
	}
}

/// Runs `app` in its window until it quits.
pub fn run(gpu: Gpu, app: Kraken) -> ! {
	let options = options();
	stencil_platform::run(options.clone(), DocWindow::new(Rc::new(gpu), app, &options))
}

impl Kraken {
	/// Publishes the traffic-light inset as `--tl-inset` (0 in full screen).
	fn sync_inset(&mut self, host: &Host) {
		let root = self.ui.root();
		let inset = host.traffic_lights_inset();
		self.ui.set_style_prop(root, "--tl-inset", &format!("{inset}px"));
	}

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
	fn attached(&mut self, host: &mut Host) {
		let proxy = host.window().proxy();
		self.session.waker.set(move || proxy.wake());
		self.dark = host.dark_appearance();
		self.sync_inset(host);
		self.schedule_poll();
		self.schedule_auto_fetch();
		self.poll();
		self.render();
	}

	fn host_event(&mut self, host: &mut Host, event: &Event) -> bool {
		match event {
			Event::Appearance { dark } => {
				self.dark = *dark;
				self.render();
				true
			},
			Event::Fullscreen(_) => {
				self.sync_inset(host);
				false
			},
			Event::WindowFocus(focused) => {
				self.focused = *focused;
				if *focused {
					self.session.refresh();
				}
				false
			},
			_ => false,
		}
	}

	fn tick(&mut self, now_ms: f64) -> bool {
		super::terminal::tick(self, now_ms)
	}

	fn wake(&mut self, _host: &mut Host) {
		self.poll();
	}

	fn sync(&mut self, host: &mut Host) {
		if self.quit {
			host.quit();
		}
	}
}
