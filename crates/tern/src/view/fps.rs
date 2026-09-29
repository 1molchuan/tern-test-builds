//! The FPS meter (palette: Debug: Show FPS): a readout in the window's
//! bottom-right corner of the frames drawn per second.
//!
//! Every drawn frame runs [`Doc::tick`](stencil_window::Doc::tick), which
//! counts it here ([`tick`]); a timer turns the count into the readout once
//! a second. Frames are drawn on demand, so an idle window reads about
//! 1 fps: the readout's own repaint. The meter never asks for frames
//! itself, which would pin it at the display's rate.

use stencil_ui::{NodeId, TimerId, ui};

use super::Tern;

/// How often the readout updates (document ms).
const SAMPLE_MS: f64 = 1000.0;

/// The mounted meter and its count.
#[derive(Default)]
pub struct Meter {
	/// `#fps`; `[hidden]` while off.
	root:   NodeId,
	/// The readout's text.
	value:  NodeId,
	/// Frames drawn since `since`.
	frames: u32,
	/// Document time (ms) the count started.
	since:  f64,
	/// The next sample while on.
	timer:  Option<TimerId>,
}

/// Mounts the hidden meter into `<body>`.
pub fn mount(app: &mut Tern) {
	let ui = &mut app.ui;
	let body = ui.body();
	let r = ui!(ui, body =>
		<div id="fps" class="tn-fps" hidden aria-hidden="true"><span ref=value class="mono"/></div>
	);
	app.fps = Meter { root: r.root, value: r.value, ..Meter::default() };
}

/// Whether the meter shows.
pub const fn is_open(app: &Tern) -> bool {
	app.fps.timer.is_some()
}

/// Shows the meter, or hides it.
pub fn toggle(app: &mut Tern) {
	let m = &mut app.fps;
	if let Some(timer) = m.timer.take() {
		app.ui.cancel_timer(timer);
		app.ui.set_attr(m.root, "hidden", true);
		return;
	}
	m.frames = 0;
	m.since = app.ui.now;
	app.ui.set_text(m.value, "– fps");
	app.ui.remove_attr(m.root, "hidden");
	m.timer = Some(app.ui.after(SAMPLE_MS, sample));
}

/// Counts a drawn frame while the meter shows.
pub const fn tick(app: &mut Tern) {
	if app.fps.timer.is_some() {
		app.fps.frames += 1;
	}
}

/// Shows the frames counted since the last sample per second and starts the
/// next count.
fn sample(app: &mut Tern) {
	let now = app.ui.now;
	let m = &mut app.fps;
	let fps = f64::from(m.frames) * 1000.0 / (now - m.since).max(1.0);
	m.frames = 0;
	m.since = now;
	app.ui.set_text(m.value, &format!("{fps:.0} fps"));
	m.timer = Some(app.ui.after(SAMPLE_MS, sample));
}
