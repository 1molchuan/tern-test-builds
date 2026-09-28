//! The diff surface (placeholder until the diff view lands).

use super::Kraken;

/// The mounted diff surface.
#[derive(Default)]
pub struct Diff;

/// Mounts the diff surface.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs the diff surface.
pub const fn sync(_app: &mut Kraken) {}

/// The picked rows' text for copying.
pub fn picked_text(_app: &Kraken) -> String {
	String::new()
}

/// Opens find-in-diff.
pub const fn open_search(_app: &mut Kraken) {}
