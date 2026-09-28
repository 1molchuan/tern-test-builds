//! Preferences (placeholder until the preferences view lands).

use super::Kraken;

/// A preferences page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
	/// General.
	General,
}

/// The mounted preferences.
#[derive(Default)]
pub struct Prefs {
	/// The open page.
	page: Option<Page>,
}

impl Prefs {
	/// Whether preferences are showing.
	pub const fn is_open(&self) -> bool {
		self.page.is_some()
	}
}

/// Whether preferences are showing.
pub const fn is_open(app: &Kraken) -> bool {
	app.prefs.is_open()
}

/// Opens preferences at `page`.
pub fn open(app: &mut Kraken, page: Option<Page>) {
	app.prefs.page = Some(page.unwrap_or(Page::General));
	app.render();
}

/// Closes preferences.
pub fn close(app: &mut Kraken) {
	app.prefs.page = None;
}

/// Mounts preferences.
pub const fn mount(_app: &mut Kraken) {}

/// Syncs preferences.
pub const fn sync(_app: &mut Kraken) {}
