//! The welcome screen (placeholder until the welcome view lands).

use std::path::Path;

use super::Kraken;

/// The mounted welcome screen.
#[derive(Default)]
pub struct Welcome;

/// Mounts the welcome screen.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs the welcome screen.
pub const fn sync(_app: &mut Kraken) {}

/// Opens the repository at `path` (noting failures).
pub fn open_path(app: &mut Kraken, path: &Path) {
	if let Err(error) = app.session.open(path) {
		app.session.notes.push(crate::session::notes::Level::Error, "Could not open", error);
	}
	app.render();
}
