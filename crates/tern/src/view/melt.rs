//! The Doom melt: when the session showing closes, or the daemon goes
//! away, the window's last frame melts down in ragged strips (Doom's
//! screen wipe) and uncovers what the window shows next.
//!
//! It is an engine effect ([`stencil_ui::Effect::Melt`]), not DOM: the
//! document renders its last frame into a GPU texture and the renderer's
//! filter pipeline shifts that texture per strip every frame
//! ([`stencil_ui::effect`], `stencil_gfx::melt`). DOM columns could only
//! slide rebuilt copies of the UI; the effect moves the exact pixels the
//! window showed, glass and terminal output included, at any window size.
//! Under reduced motion the engine plays a crossfade instead.
//!
//! The session asks for it with
//! [`Session::melt`](crate::session::Session::melt)
//! ([`Session::close_space`](crate::session::Session::close_space) sets it,
//! so does the daemon client when the connection drops). [`hold`] then keeps
//! the DOM as it was until the next paint has captured it, and renders the
//! change right after.

use std::{fmt, str::FromStr};

use stencil_ui::Effect;
#[cfg(not(target_arch = "wasm32"))]
use stencil_window::Settle;
use stencil_window::grammar::Arg;

use super::Tern;

/// Starts the melt the session asked for. Returns whether the DOM must hold
/// still for the capture ([`Tern::render`] skips syncing; the capture's
/// follow-up renders).
pub fn hold(app: &mut Tern) -> bool {
	if std::mem::take(&mut app.session.melt) {
		app.ui.play_effect_then(Effect::Melt, Tern::render);
	}
	app.ui.effect_capture_pending()
}

/// World command `melt [progress]`: closes the current session through the real
/// path and lets `progress` (0–1, default 1) of the melt play, so a following
/// `freeze-anims` holds it there.
///
/// Under Reduce Motion the engine plays a fade instead, so `progress` is of the
/// fade's shorter run.
#[cfg(not(target_arch = "wasm32"))]
pub fn run(app: &mut Tern, progress: Progress) -> Settle<Tern> {
	let space = app.session.space;
	app.session.close_space(space);
	app.render();
	let effect = if app.ui.reduced_motion {
		Effect::Fade
	} else {
		Effect::Melt
	};
	Settle::After(effect.duration() * f64::from(progress.0) / 1000.0)
}

/// A melt timeline position in thousandths (so world commands compare
/// exactly).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress(pub u16);

impl Progress {
	/// The whole melt.
	pub const END: Self = Self(1000);
}

/// `0`–`1` (`0.45`).
impl FromStr for Progress {
	type Err = &'static str;

	fn from_str(word: &str) -> Result<Self, Self::Err> {
		const RANGE: &str = "expected a progress from 0 to 1";
		let v: f64 = word.trim().parse().map_err(|_| RANGE)?;
		if !(0.0..=1.0).contains(&v) {
			return Err(RANGE);
		}
		u16::try_from((v * 1000.0).round() as i64)
			.map(Self)
			.map_err(|_| RANGE)
	}
}

impl fmt::Display for Progress {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}", f64::from(self.0) / 1000.0)
	}
}

impl Arg for Progress {}
