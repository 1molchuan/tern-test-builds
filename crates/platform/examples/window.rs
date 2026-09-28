//! Live smoke test for the native hosts (macOS, Windows): opens the Stencil
//! window, logs every event, resize and fps, and renders nothing. Checks
//! traffic-light placement (macOS), resize callbacks and input delivery.

use stencil_platform::{App, Event, FrameTime, Host, Size, WindowOptions};

/// Counts frames and logs everything the host delivers.
struct Smoke {
	/// Frames since `window_start`.
	frames:       u32,
	/// Start of the current one-second fps window.
	window_start: f64,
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
	stencil_platform::run(options, Smoke { frames: 0, window_start: 0.0 });
}
