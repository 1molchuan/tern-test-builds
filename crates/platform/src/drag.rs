//! Drag and drop with the system (Electron's HTML5 drops plus
//! `webContents.startDrag`): files, text and URLs dragged onto a window
//! arrive as [`Event::DragEnter`](crate::Event::DragEnter) …
//! [`Event::Drop`](crate::Event::Drop), answered with
//! [`Host::set_drop_operation`](crate::Host::set_drop_operation); the app
//! drags its own data out with [`Host::start_drag`](crate::Host::start_drag)
//! and learns the outcome from [`Event::DragEnded`](crate::Event::DragEnded).

use std::{path::PathBuf, sync::Arc};

/// What a drag carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DragData {
	/// Files by path (macOS, Windows).
	pub files: Vec<PathBuf>,
	/// Files by contents: web drops, where pages see no paths.
	pub blobs: Vec<Blob>,
	/// Plain text.
	pub text:  Option<String>,
	/// URLs (links, `text/uri-list`).
	pub urls:  Vec<String>,
}

/// A dropped file's contents (the web).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blob {
	/// File name without directories.
	pub name:  String,
	/// Media type (`image/png`; empty when the browser does not know it).
	pub mime:  String,
	/// Contents (shared, so clones are cheap).
	pub bytes: Arc<[u8]>,
}

/// What a drag over the window carries, known before the drop (browsers
/// reveal the data only on drop).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DragKinds {
	/// Number of files (paths or blobs).
	pub files: usize,
	/// Plain text is available.
	pub text:  bool,
	/// URLs are available.
	pub urls:  bool,
}

/// What a completed drop does with the data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DropOp {
	/// The target copies the data.
	Copy,
	/// The target moves it (the source removes its copy).
	Move,
	/// The target links to it (alias, shortcut).
	Link,
}

/// The set of [`DropOp`]s a drag source allows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct DragOps(u8);

impl DragOps {
	/// No operation.
	pub const NONE: Self = Self(0);
	/// Copy only.
	pub const COPY: Self = Self(1);
	/// Move only.
	pub const MOVE: Self = Self(2);
	/// Link only.
	pub const LINK: Self = Self(4);
	/// Copy, move and link.
	pub const ALL: Self = Self(7);

	/// The set with `op` added.
	#[must_use]
	pub const fn with(self, op: DropOp) -> Self {
		Self(self.0 | Self::of(op).0)
	}

	/// Whether `op` is allowed.
	pub const fn contains(self, op: DropOp) -> bool {
		self.0 & Self::of(op).0 != 0
	}

	/// Whether no operation is allowed.
	pub const fn is_empty(self) -> bool {
		self.0 == 0
	}

	/// The set holding just `op`.
	const fn of(op: DropOp) -> Self {
		match op {
			DropOp::Copy => Self::COPY,
			DropOp::Move => Self::MOVE,
			DropOp::Link => Self::LINK,
		}
	}
}

impl From<DropOp> for DragOps {
	fn from(op: DropOp) -> Self {
		Self::of(op)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn op_sets_hold_exactly_what_was_added() {
		let set = DragOps::NONE.with(DropOp::Copy).with(DropOp::Link);
		assert!(set.contains(DropOp::Copy) && set.contains(DropOp::Link));
		assert!(!set.contains(DropOp::Move));
		assert!(DragOps::NONE.is_empty());
		assert_eq!(DragOps::ALL, DragOps::COPY.with(DropOp::Move).with(DropOp::Link));
	}
}
