//! Process profiling: samples a running process's call stacks with the
//! platform's profiler and reads them into a [`Profile`] to draw a flame
//! graph from.
//!
//! - macOS: `/usr/bin/sample` (every thread every millisecond, symbols read by
//!   `CoreSymbolication`); the profile is its report, kept as written.
//! - Linux: `perf record` (on-CPU samples at 999 Hz with call graphs) read
//!   back through `perf script`; needs `perf` installed and a
//!   `kernel.perf_event_paranoid` that lets the user profile the process.
//! - Windows: an in-process sampler: every thread is suspended in turn, its
//!   stack walked and its frames named by `DbgHelp` (PDBs found beside the
//!   binaries or through `_NT_SYMBOL_PATH`).
//!
//! Linux and Windows write the stacks as folded text ([`folded`]: one
//! `thread;outer;…;inner count` line per distinct stack after a `# key: value`
//! header). [`load`] reads either form back. Rust symbols are demangled
//! (legacy and v0, hashes dropped); the platform tools demangle C++ and
//! Swift themselves.
//!
//! A [`Recording`] runs the profiler on a thread of its own and wakes the
//! caller once the profile is read; [`Recording::stop`] ends sampling early
//! and keeps what was sampled. The model ([`Profile`], [`Tree`]) builds on
//! every target; recording exists outside the browser and samples where
//! [`SUPPORTED`] is true.
//!
//! ```no_run
//! # #[cfg(target_os = "macos")]
//! # {
//! use std::{sync::Arc, time::Duration};
//!
//! use stencil_platform::profile::{Recording, Shape};
//!
//! let out = std::env::temp_dir().join("tern.sample.txt");
//! let recording = Recording::start(4242, Duration::from_secs(5), out, Arc::new(|| {}));
//! std::thread::sleep(Duration::from_secs(6));
//! if let Some(Ok(profile)) = recording.take() {
//! 	let tree = profile.tree(Shape { hide_idle: true, ..Shape::default() });
//! 	println!("{} samples on CPU", tree.nodes[0].total);
//! }
//! # }
//! ```

pub mod folded;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
mod model;
#[cfg(not(target_arch = "wasm32"))]
mod record;
pub mod sample;
mod symbol;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod win;

use std::{fmt, io, path::Path};

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use self::record::Job;
#[cfg(not(target_arch = "wasm32"))]
pub use self::record::{Phase, Recording};
pub use self::{
	model::{Builder, Frame, Function, Label, Meta, Node, Profile, Shape, Stack, Tree},
	symbol::{compact, demangle, is_idle, short},
};

/// Whether this target can record profiles ([`Recording`] samples
/// something).
pub const SUPPORTED: bool = cfg!(any(target_os = "macos", target_os = "linux", windows));

/// The file extension a recording on this platform writes: `sample.txt`
/// (the `sample` report) on macOS, `folded` elsewhere.
pub const EXTENSION: &str = if cfg!(target_os = "macos") {
	"sample.txt"
} else {
	"folded"
};

/// Wakes the front end after a recording's state changed.
pub type Wake = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Why a profile could not be recorded or read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
	/// The process is gone (it exited before or while it was sampled).
	Gone,
	/// The user may not examine the process: the tool's message.
	Denied(String),
	/// The platform's profiler is missing or unusable: what it needs.
	Missing(String),
	/// Sampling ended without a single stack.
	Empty,
	/// The file is not a profile Tern reads: what is wrong with it.
	Unreadable(String),
	/// Anything else: the tool's own message.
	Failed(String),
}

impl Error {
	/// What happened, in one sentence fit for a title.
	pub const fn title(&self) -> &'static str {
		match self {
			Self::Gone => "The process exited",
			Self::Denied(_) => "Not allowed to profile this process",
			Self::Missing(_) => "No profiler available",
			Self::Empty => "Nothing was sampled",
			Self::Unreadable(_) => "Couldn't read the profile",
			Self::Failed(_) => "Profiling failed",
		}
	}

	/// The details: the tool's message or what to do.
	pub fn detail(&self) -> &str {
		match self {
			Self::Gone => "It is no longer running, so there is nothing to sample.",
			Self::Empty => "The process ran no code that could be sampled while it was recorded.",
			Self::Denied(why) | Self::Missing(why) | Self::Unreadable(why) | Self::Failed(why) => why,
		}
	}
}

impl fmt::Display for Error {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{}: {}", self.title(), self.detail())
	}
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
	fn from(err: io::Error) -> Self {
		match err.kind() {
			io::ErrorKind::NotFound => Self::Gone,
			io::ErrorKind::PermissionDenied => Self::Denied(err.to_string()),
			_ => Self::Failed(err.to_string()),
		}
	}
}

/// Reads the profile at `path`: a macOS `sample` report or folded stacks
/// ([`sample::parse`], [`folded::parse`]).
///
/// # Errors
/// [`Error::Unreadable`] when the file cannot be read or is neither form;
/// [`Error::Empty`] when it holds no stack.
pub fn load(path: &Path) -> Result<Profile, Error> {
	let bytes = std::fs::read(path)
		.map_err(|err| Error::Unreadable(format!("{}: {err}", path.display())))?;
	parse(&String::from_utf8_lossy(&bytes))
}

/// Reads a profile from its text ([`load`] without the file).
///
/// # Errors
/// As [`load`].
pub fn parse(text: &str) -> Result<Profile, Error> {
	let profile = if sample::is_report(text) {
		sample::parse(text)?
	} else {
		folded::parse(text)?
	};
	if profile.stacks.is_empty() {
		return Err(Error::Empty);
	}
	Ok(profile)
}
