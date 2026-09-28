//! The ⌘K palette (placeholder until the palette view lands).

use super::Kraken;

/// What the palette lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
	/// Everything.
	All,
	/// Commands only.
	Commands,
	/// Branches.
	Branches,
	/// Open tabs.
	Tabs,
}

/// The mounted palette.
#[derive(Default)]
pub struct Palette {
	/// Showing.
	open: bool,
}

/// Opens the palette at `scope`.
pub const fn open(app: &mut Kraken, _scope: Scope) {
	app.palette.open = true;
}

/// Closes the palette.
pub const fn close(app: &mut Kraken) {
	app.palette.open = false;
}

/// Whether the palette shows.
pub const fn is_open(app: &Kraken) -> bool {
	app.palette.open
}

/// Mounts the palette.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs the palette.
pub const fn sync(_app: &mut Kraken) {}
