//! The platform's tree watch where it has one ([`stencil_platform::watch`]:
//! macOS, Linux, Windows). Elsewhere (iOS) a watch never starts: the
//! [`crate::worker`] then reports the root as not live, and folders re-list
//! when expanded or refreshed.

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub use stencil_platform::watch::{Event, Sink, TreeWatch, tree};

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub use self::none::{Event, Sink, TreeWatch, tree};

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod none {
	use std::{
		io,
		path::{Path, PathBuf},
		time::Duration,
	};

	/// One change a watch reports (as [`stencil_platform::watch::Event`]).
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

	/// Receives coalesced batches.
	pub type Sink = Box<dyn FnMut(Vec<Event>) + Send>;

	/// No watch can exist here.
	pub enum TreeWatch {}

	impl TreeWatch {
		/// Unreachable: no watch exists.
		pub const fn recursive(&self) -> bool {
			match *self {}
		}

		/// Unreachable: no watch exists.
		pub const fn add(&self, _dir: &Path) {
			match *self {}
		}

		/// Unreachable: no watch exists.
		pub const fn remove(&self, _dir: &Path) {
			match *self {}
		}

		/// Unreachable: no watch exists.
		pub const fn live(&self) -> bool {
			match *self {}
		}
	}

	/// Always fails: this platform has no file watching.
	pub fn tree(_root: &Path, _latency: Duration, _sink: Sink) -> io::Result<TreeWatch> {
		Err(io::Error::new(io::ErrorKind::Unsupported, "no file watching on this platform"))
	}
}
