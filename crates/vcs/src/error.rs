//! Error type of repository discovery, diff rendering and patch application.

use std::path::PathBuf;

/// Crate-wide result alias.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Unified error for all VCS operations.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The directory is not inside a git repository.
	#[error("not a repository: {path}")]
	NotARepository {
		/// Directory the lookup started from.
		path: PathBuf,
	},

	/// A 3-way patch application hit conflicting changes.
	#[error("merge conflict in {} file(s)", paths.len())]
	Conflict {
		/// Worktree-relative paths left in a conflicted state.
		paths: Vec<String>,
	},

	/// A patch did not apply (context mismatch, missing file, malformed input).
	#[error("patch does not apply: {message}")]
	PatchFailed {
		/// Human-readable reason, including the offending path when known.
		message: String,
	},

	/// A read through the git CLI (reftable refs, the working-tree summary)
	/// exceeded its deadline and was killed.
	#[error("timed out: {command}")]
	CliTimeout {
		/// Rendered command line.
		command: String,
	},

	/// No git on the search path runs, so nothing ran: why (each one tried
	/// and how it failed, or none found).
	#[error("{0}")]
	NoGit(String),

	/// Filesystem error outside any more specific failure mode.
	#[error(transparent)]
	Io(#[from] std::io::Error),

	/// An underlying gix failure that has no dedicated variant.
	#[error("{context}: {message}")]
	Backend {
		/// Operation being performed (`"git diff"`, `"git apply"`, …).
		context: &'static str,
		/// Backend error rendered as text (full source chain).
		message: String,
	},

	/// The rendered output crossed the caller's byte cap
	/// (`DiffOptions::max_bytes`); the operation stopped without producing it.
	#[error("`{operation}` output exceeds the {limit}-byte cap")]
	OutputTooLarge {
		/// Operation name (camelCase).
		operation: &'static str,
		/// The cap that was crossed, in bytes.
		limit:     usize,
	},
}

impl Error {
	/// Wrap an arbitrary backend error with the operation it occurred in.
	pub fn backend(context: &'static str, err: impl std::fmt::Display) -> Self {
		Self::Backend { context, message: err.to_string() }
	}
}
