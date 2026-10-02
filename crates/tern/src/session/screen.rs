//! Screen blocks: a pane's host's display, live and controllable.
//!
//! Pointer, wheel, keyboard and clipboard go back to the host: screen
//! sharing over Tern's own links, the session daemon there hosting it,
//! `stencil_screen` the protocol.
//!
//! The session keeps only what every window shows the same and the
//! published structure restores ([`ScreenBlock`]: which display, fit or
//! actual size, control or view only); the session with the host, the
//! frames and the input are each window's ([`crate::view::screen`]).

use serde::{Deserialize, Serialize};

use super::{Body, Pane, Session};

/// What a screen block calls itself (its header, tab and palette rows).
pub const TITLE: &str = "Screen";

/// What a screen block shows and how.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenBlock {
	/// The display shared (the host's `Display::id`); `None`: its main
	/// display.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub display: Option<String>,
	/// One frame pixel per device pixel in a scroller; else the frame fits
	/// the block (scaled down, never up).
	#[serde(default)]
	pub actual:  bool,
	/// Pointer, wheel and keys go to the host; else view only.
	#[serde(default = "on")]
	pub control: bool,
}

/// Serde's default for [`ScreenBlock::control`].
const fn on() -> bool {
	true
}

impl Default for ScreenBlock {
	fn default() -> Self {
		Self::new()
	}
}

impl ScreenBlock {
	/// A new block: the host's main display, fitted, with control.
	pub const fn new() -> Self {
		Self { display: None, actual: false, control: true }
	}
}

impl Pane {
	/// A screen block in `cwd` (the directory of the pane it opened
	/// beside).
	pub(super) fn screen_block(id: u64, cwd: std::path::PathBuf, block: ScreenBlock) -> Self {
		Self { body: Body::Screen(block), ..Self::new(id, cwd, None) }
	}

	/// A screen block's display and modes.
	pub const fn screen(&self) -> Option<&ScreenBlock> {
		match &self.body {
			Body::Screen(block) => Some(block),
			_ => None,
		}
	}

	/// A screen block's display and modes, mutably.
	pub const fn screen_mut(&mut self) -> Option<&mut ScreenBlock> {
		match &mut self.body {
			Body::Screen(block) => Some(block),
			_ => None,
		}
	}
}

impl Session {
	/// Opens a screen block of the current host's display beside the
	/// focused pane, in its directory (no tab open: a tab of its own); it
	/// takes focus. Returns its id.
	pub fn new_screen(&mut self) -> u64 {
		tracing::debug!(kind = "screen", "screen block requested");
		let cwd = self.start_dir();
		let focus = self.focus_id();
		let id = self.id();
		self
			.panes
			.push(Pane::screen_block(id, cwd, ScreenBlock::new()));
		self.open_beside(focus, id);
		id
	}

	/// Changes screen block `id` with `change` (another display, fit or
	/// actual size, control or view only); every window follows.
	fn change_screen(&mut self, id: u64, change: impl FnOnce(&mut ScreenBlock)) {
		let Some(block) = self.pane_mut(id).and_then(Pane::screen_mut) else {
			return;
		};
		let before = block.clone();
		change(block);
		if *block != before {
			self.touch();
		}
	}

	/// Shows display `display` (`None`: the host's main one) in screen
	/// block `id`.
	pub fn set_screen_display(&mut self, id: u64, display: Option<String>) {
		self.change_screen(id, |b| b.display = display);
	}

	/// Shows screen block `id` at actual size (one frame pixel per device
	/// pixel, scrolling) or fitted.
	pub fn set_screen_actual(&mut self, id: u64, actual: bool) {
		self.change_screen(id, |b| b.actual = actual);
	}

	/// Sends screen block `id`'s pointer and keys to its host (`control`) or
	/// only shows it.
	pub fn set_screen_control(&mut self, id: u64, control: bool) {
		self.change_screen(id, |b| b.control = control);
	}
}

#[cfg(test)]
mod tests {
	use super::ScreenBlock;

	#[test]
	fn a_saved_block_without_modes_has_control_and_fits() {
		let block: ScreenBlock = serde_json::from_str("{}").expect("parses");
		assert_eq!(block, ScreenBlock::new());
		assert!(block.control && !block.actual && block.display.is_none());
		let shown = ScreenBlock { display: Some(String::from("2")), actual: true, control: false };
		let json = serde_json::to_string(&shown).expect("serializes");
		assert_eq!(serde_json::from_str::<ScreenBlock>(&json).expect("parses back"), shown);
	}
}
