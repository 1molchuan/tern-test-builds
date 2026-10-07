//! Carly blocks: the window's conversation with Carly as a chat in a block.
//!
//! The conversation is the window's (one Carly per window,
//! `view::carly`); a Carly block keeps nothing of its own but that it is
//! one, which the published structure records so it comes back. It names no
//! directory ([`Session::place`]): Carly works across the window, so its
//! header, the status line and the tab bar show no place for it.

use super::{Body, Pane, Session};

/// What a Carly block calls itself (its header, tab and palette rows).
pub const TITLE: &str = "Carly";

impl Pane {
	/// A Carly block in `cwd` (the directory of the pane it opened beside,
	/// never shown).
	pub(super) fn carly_block(id: u64, cwd: std::path::PathBuf) -> Self {
		Self { body: Body::Carly, ..Self::new(id, cwd, None) }
	}

	/// Whether it is a Carly block.
	pub const fn is_carly(&self) -> bool {
		matches!(self.body, Body::Carly)
	}
}

impl Session {
	/// Opens a Carly block beside the focused pane (no tab open: a tab of its
	/// own); it takes focus. Returns its id.
	pub fn new_carly(&mut self) -> u64 {
		tracing::debug!(kind = "carly", "carly block requested");
		let cwd = self.start_dir();
		let focus = self.focus_id();
		let id = self.id();
		self.panes.push(Pane::carly_block(id, cwd));
		self.open_beside(focus, id);
		id
	}
}
