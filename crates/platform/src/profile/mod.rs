//! Process profiling: samples a running process's call stacks with the
//! platform's profiler and reads them into a [`Profile`] to draw a flame
//! graph from.
//!
//! - macOS: `/usr/bin/sample` (every thread every millisecond, symbols read by
//!   `CoreSymbolication`); the profile is its report, kept as written.
//! - Linux: `perf record` (on-CPU samples at 999 Hz with call graphs) read back
//!   through `perf script`; needs `perf` installed and a
//!   `kernel.perf_event_paranoid` that lets the user profile the process.
//! - Windows: an in-process sampler: every thread is suspended in turn, its
//!   stack walked and its frames named by `DbgHelp` (PDBs found beside the
//!   binaries or through `_NT_SYMBOL_PATH`).
//!
//! Linux and Windows write the stacks as folded text ([`folded`]: one
//! `thread;outer;…;inner count` line per distinct stack after a `# key: value`
//! header). [`load`] reads either form back, and [`Parser`] reads it as its
//! text arrives in pieces (a file hub's, a pipe's). Rust symbols are demangled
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
/// ([`sample`], [`folded`]).
///
/// # Errors
/// [`Error::Unreadable`] when the file cannot be read or is neither form;
/// [`Error::Empty`] when it holds no stack.
pub fn load(path: &Path) -> Result<Profile, Error> {
	let bytes =
		std::fs::read(path).map_err(|err| Error::Unreadable(format!("{}: {err}", path.display())))?;
	let mut parser = Parser::new();
	parser.feed(&bytes)?;
	parser.finish()
}

/// Reads a profile from its text ([`load`] without the file).
///
/// # Errors
/// As [`load`].
pub fn parse(text: &str) -> Result<Profile, Error> {
	let mut parser = Parser::new();
	parser.feed(text.as_bytes())?;
	parser.finish()
}

/// Reads a profile as its text arrives in pieces of any size (a file hub's,
/// a pipe's): lines may straddle pieces; each line is read as UTF-8 lossily.
///
/// The first non-blank line tells a `sample` report from folded stacks.
pub struct Parser {
	/// What the text is, once its first non-blank line said.
	form:    Form,
	/// The line the last piece ended inside.
	partial: Vec<u8>,
	/// Why the text is unreadable, once a line said.
	failed:  Option<Error>,
}

/// What a [`Parser`] reads.
enum Form {
	/// Nothing but blank lines yet: how many.
	Undecided(usize),
	/// A `sample` report.
	Sample(sample::Reader),
	/// Folded stacks.
	Folded(folded::Reader),
}

impl Form {
	/// Reads one line's bytes (`ended`: a line break followed them, which
	/// takes a `\r` before it along).
	fn line(&mut self, bytes: &[u8], ended: bool) -> Result<(), Error> {
		let bytes = if ended {
			bytes.strip_suffix(b"\r").unwrap_or(bytes)
		} else {
			bytes
		};
		let line = String::from_utf8_lossy(bytes);
		if let Self::Undecided(blank) = self {
			if line.trim().is_empty() {
				*blank += 1;
				return Ok(());
			}
			let blank = *blank;
			*self = if sample::is_report(&line) {
				Self::Sample(sample::Reader::new())
			} else {
				Self::Folded(folded::Reader::new(blank, &line))
			};
		}
		match self {
			Self::Undecided(_) => Ok(()),
			Self::Sample(reader) => {
				reader.line(&line);
				Ok(())
			},
			Self::Folded(reader) => reader.line(&line),
		}
	}
}

impl Default for Parser {
	fn default() -> Self {
		Self::new()
	}
}

impl Parser {
	/// Nothing read yet.
	pub const fn new() -> Self {
		Self { form: Form::Undecided(0), partial: Vec::new(), failed: None }
	}

	/// Reads `bytes`.
	///
	/// # Errors
	/// [`Error::Unreadable`] as soon as a folded line is malformed (and from
	/// then on).
	pub fn feed(&mut self, bytes: &[u8]) -> Result<(), Error> {
		let _span = tracing::debug_span!("profile_parse", bytes = bytes.len()).entered();
		let Self { form, partial, failed } = self;
		if let Some(error) = failed {
			return Err(error.clone());
		}
		let mut rest = bytes;
		while let Some(at) = rest.iter().position(|&b| b == b'\n') {
			let line = &rest[..at];
			rest = &rest[at + 1..];
			let read = if partial.is_empty() {
				form.line(line, true)
			} else {
				partial.extend_from_slice(line);
				let read = form.line(partial, true);
				partial.clear();
				read
			};
			if let Err(error) = read {
				*failed = Some(error.clone());
				return Err(error);
			}
		}
		partial.extend_from_slice(rest);
		Ok(())
	}

	/// The profile.
	///
	/// # Errors
	/// [`Error::Unreadable`] when a folded line was malformed or a `sample`
	/// report has no call graph; [`Error::Empty`] when the text holds no
	/// stack.
	pub fn finish(self) -> Result<Profile, Error> {
		let Self { mut form, partial, failed } = self;
		if let Some(error) = failed {
			return Err(error);
		}
		if !partial.is_empty() {
			form.line(&partial, false)?;
		}
		let profile = match form {
			Form::Undecided(_) => return Err(Error::Empty),
			Form::Sample(reader) => reader.finish()?,
			Form::Folded(reader) => reader.finish(),
		};
		if profile.stacks.is_empty() {
			return Err(Error::Empty);
		}
		Ok(profile)
	}
}
