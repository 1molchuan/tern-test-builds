//! The pattern editor window the context menu opens (Swift's
//! `openPatternEditor`).
//!
//! Menu handlers have no host, so they queue a request that
//! [`Pet::open_pattern_editor`] runs in
//! [`Doc::sync`](stencil_window::Doc::sync): a window still open comes to the
//! front, else a new one opens over the pet's [`Shared`] state (the pet picks
//! up its edits through [`Shared::revision`]).
//!
//! [`Shared`]: crate::shared::Shared
//! [`Shared::revision`]: crate::shared::Shared::revision

use std::rc::Rc;

use super::Pet;
use crate::windows::editor::PatternEditor;

/// The pattern editor window.
#[derive(Default)]
pub struct Windows {
	/// Requested since the last sync.
	pub pending: bool,
	/// The pattern editor, once opened.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	editor:      Option<stencil_platform::Window>,
}

impl Pet {
	/// A pattern editor over the pet's [`Shared`] state, its fonts set up
	/// as the pet's ([`Pet::with_fonts`]).
	///
	/// [`Shared`]: crate::shared::Shared
	pub fn pattern_editor(&self) -> PatternEditor {
		let mut editor = PatternEditor::new(Rc::clone(&self.shared));
		if let Some(fonts) = self.fonts {
			fonts(&mut editor.ui.fonts);
		}
		editor
	}

	/// Opens the pattern editor (or brings it to the front) at the next
	/// sync; headless sessions show it as the `editor` companion instead.
	pub const fn request_pattern_editor(&mut self) {
		if self.windowed {
			self.windows.pending = true;
		}
	}

	/// Opens the requested pattern editor.
	#[cfg(any(target_os = "macos", target_os = "linux", windows))]
	pub(super) fn open_pattern_editor(&mut self, host: &mut stencil_platform::Host) {
		if !std::mem::take(&mut self.windows.pending) {
			return;
		}
		if let Some(open) = self
			.windows
			.editor
			.as_ref()
			.filter(|open| open.is_visible())
		{
			open.show(true);
			return;
		}
		let opened = stencil_window::open(
			host,
			self.pattern_editor(),
			<Pet as stencil_window::App>::extensions(),
			&PatternEditor::options(),
			"editor",
		);
		opened.show(true);
		self.windows.editor = Some(opened);
	}
}
