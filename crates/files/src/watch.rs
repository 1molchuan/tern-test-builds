//! The platform's tree watch where it has one ([`stencil_os::watch`]:
//! macOS, Linux, Windows). Elsewhere (iOS) a watch never starts: the
//! [`crate::worker`] then reports the root as not live, and folders re-list
//! when expanded or refreshed.

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub use stencil_os::watch::{Event, TreeWatch, tree};

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub use self::none::{Event, TreeWatch, tree};

/// Whether a change at `rel` in `.git` (`.git` or `.git/…`, relative to the
/// worktree) can change what `git status` reports: the index, `HEAD`, refs,
/// a merge, or the exclude file; not objects, logs or hooks.
pub fn git_state_changed(rel: &[u8]) -> bool {
	let inner = rel.strip_prefix(b".git/").unwrap_or_default();
	inner.is_empty()
		|| inner == b"index"
		|| inner == b"HEAD"
		|| inner.starts_with(b"refs")
		|| inner == b"MERGE_HEAD"
		|| inner == b"info"
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod none {
	use std::{
		io,
		path::{Path, PathBuf},
		time::Duration,
	};

	/// One change a watch reports (as [`stencil_os::watch::Event`]).
	#[expect(dead_code, reason = "no watch exists to report one; the worker matches them")]
	#[derive(Clone, Debug, PartialEq, Eq, Hash)]
	pub enum Event {
		/// Entries directly inside this directory changed.
		Dir(PathBuf),
		/// This watched file changed.
		File(PathBuf),
		/// This watched file went away.
		Removed(PathBuf),
		/// Events were lost under this path.
		Rescan(PathBuf),
	}

	/// No watch can exist here.
	#[derive(Clone, Copy)]
	#[expect(
		clippy::empty_enums,
		reason = "uninhabited on purpose: no watch can be made on this platform, and `!` is unstable"
	)]
	pub enum TreeWatch {}

	impl TreeWatch {
		/// Unreachable: no watch exists.
		pub const fn recursive(self) -> bool {
			match self {}
		}

		/// Unreachable: no watch exists.
		pub const fn add(self, _dir: &Path) {
			match self {}
		}

		/// Unreachable: no watch exists.
		pub const fn remove(self, _dir: &Path) {
			match self {}
		}

		/// Unreachable: no watch exists.
		pub const fn live(self) -> bool {
			match self {}
		}
	}

	/// Always fails: this platform has no file watching.
	pub fn tree(
		_root: &Path,
		_latency: Duration,
		_sink: impl FnMut(Vec<Event>) + Send + 'static,
	) -> io::Result<TreeWatch> {
		Err(io::Error::new(io::ErrorKind::Unsupported, "no file watching on this platform"))
	}
}
