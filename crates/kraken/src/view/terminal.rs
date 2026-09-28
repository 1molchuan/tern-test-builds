//! The terminal drawer (placeholder until the terminal view lands).

use super::Kraken;

/// The mounted terminal drawer.
#[derive(Default)]
pub struct TermView;

/// Mounts the drawer.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs the drawer.
pub const fn sync(_app: &mut Kraken) {}

/// Advances the caret blink; returns whether frames are needed.
pub const fn tick(_app: &mut Kraken, _now_ms: f64) -> bool {
	false
}
