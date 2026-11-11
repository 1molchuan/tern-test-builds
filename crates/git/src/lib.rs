//! The UI-free git core of Tern's git blocks, through the `git` executable.
//!
//! Reading snapshots, diffs and files (`read`, `diff`; `ovnfs` reads a
//! repository's ovnfs checkouts as worktrees), mutating the repository
//! ([`ops`], `lines`), laying out the commit graph ([`graph`]), the undo
//! journal ([`undo`]), the on-disk snapshot cache (`cache`) and the
//! background worker that runs all of it off the UI thread (`worker`).
//!
//! Every call runs `git -C <root> …` with `LC_ALL=C`, prompts disabled
//! (`GIT_TERMINAL_PROMPT=0`: a missing credential fails instead of hanging)
//! and the identity, SSH and signing settings of [`GitConfig`].
//!
//! Revision resolution, the patch text of commits and commit ranges (UTF-8
//! repositories), and applying UTF-8 line-staging patches go through gitoxide
//! via [`stencil_vcs`] ([`Repo::vcs`]). Staged/unstaged patches,
//! whole-worktree status, history walks, ref listing and every other mutation
//! and network operation stay on the executable (the configured program,
//! identity and signing apply there).
//!
//! Jujutsu: a colocated jj workspace opens like any git worktree and reports
//! [`VcsKind::JjColocated`]; a pure jj workspace (no git checkout at its root)
//! is refused with [`GitError::PureJj`] — Tern drives git and does not write
//! jj's store.

pub mod ai;
pub mod ai_stage;
pub mod asset;
pub mod avatars;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod cache;
pub mod diff;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod fixture;
pub mod formatting;
pub mod graph;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod lines;
pub mod model;
pub mod notes;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod omp;
pub mod ops;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod ovnfs;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod read;
pub mod repo;
pub mod repos;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
mod run;
pub mod settings;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod stream;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub mod undo;
mod wire;
pub mod worker;

use std::path::PathBuf;

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub use run::{base_command, discover, run};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(crate) use run::{log_exit, redact};
use serde::{Deserialize, Serialize};

/// Whether this build runs git in process.
///
/// That is its own repositories with the `git` executable, worker threads,
/// omp and avatar fetches. A browser tab and iOS run none of that; their
/// repositories run on an attached host.
pub const IN_PROCESS: bool =
	cfg!(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")));

/// A failed git call or repository operation.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
	/// The executable could not be started.
	#[error("cannot run {program}: {source}")]
	Spawn {
		/// The program.
		program: String,
		/// Why.
		source:  std::io::Error,
	},
	/// Non-zero exit; the message is git's stderr (or stdout when stderr is
	/// empty), trimmed.
	#[error("{message}")]
	Failed {
		/// The arguments, for logs.
		args:    String,
		/// Exit code (`None` when killed by a signal).
		code:    Option<i32>,
		/// Trimmed stderr/stdout.
		message: String,
	},
	/// The path is not inside a worktree.
	#[error(
		"{} is not inside a git repository{}",
		.path.display(),
		.detail.as_ref().map_or_default(|d| format!(": {d}"))
	)]
	NotRepo {
		/// The directory looked up from.
		path:   PathBuf,
		/// What git added to its "not a git repository" (why it stopped
		/// looking).
		detail: Option<String>,
	},
	/// git found the repository holding the path but refuses to open it (an
	/// owner it does not trust, a repository extension it does not know, a
	/// directory it cannot enter).
	#[error("git cannot open the repository at {}: {why}", .path.display())]
	Refused {
		/// The directory looked up from.
		path: PathBuf,
		/// git's reason, on one line.
		why:  String,
	},
	/// A filesystem error outside git.
	#[error("{0}")]
	Io(#[from] std::io::Error),
	/// Input rejected before running git (an empty branch name, …).
	#[error("{0}")]
	Invalid(String),
	/// A Jujutsu workspace with no colocated git checkout.
	#[error("{} is a Jujutsu workspace without a colocated git checkout", .0.display())]
	PureJj(PathBuf),
	/// No git on `PATH` runs (each one tried, and why).
	#[error("{0}")]
	NoGit(String),
	/// An in-process (gitoxide) read or patch application failed.
	#[error("{0}")]
	Vcs(#[from] stencil_vcs::Error),
}

/// Which version control owns a [`Repo`]'s worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VcsKind {
	/// Plain git.
	Git,
	/// git colocated with a Jujutsu workspace at the same root: git reads and
	/// writes are safe, and jj imports them on its next command.
	JjColocated,
}

/// A commit identity (Preferences › Profiles).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
	/// `user.name`.
	pub name:  String,
	/// `user.email`.
	pub email: String,
}

/// How git reaches SSH remotes (Preferences › SSH).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ssh {
	/// Use the system agent and `~/.ssh/config` (git's default).
	pub use_agent:   bool,
	/// Private key for `ssh -i` when not using the agent.
	pub private_key: String,
}

/// Text encoding of blobs in diffs and the file view (Preferences ›
/// Encoding).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
	/// UTF-8 (invalid bytes become U+FFFD).
	#[default]
	Utf8,
	/// ISO-8859-1: every byte is the code point of the same value.
	Latin1,
}

impl Encoding {
	/// Decodes `bytes`.
	pub fn decode(self, bytes: &[u8]) -> String {
		match self {
			Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
			Self::Latin1 => bytes.iter().map(|&b| char::from(b)).collect(),
		}
	}
}

/// Settings every git call honors.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitConfig {
	/// The git executable (Preferences › Experimental).
	pub program:      String,
	/// Author and committer override for commits, tags and merges.
	pub identity:     Option<Identity>,
	/// SSH transport.
	pub ssh:          Ssh,
	/// `commit -S` by default.
	pub sign_commits: bool,
	/// `tag -s` by default.
	pub sign_tags:    bool,
	/// `gpg.program`.
	pub gpg_program:  String,
	/// `user.signingkey` (empty: git's default key).
	pub gpg_key:      String,
	/// Blob text encoding.
	pub encoding:     Encoding,
}

impl GitConfig {
	/// These settings as another machine runs git with them: the identity,
	/// signing choices and encoding carry over; the executable, SSH key and
	/// GPG program are this machine's paths, so that host's own (`git` from
	/// its `PATH`, its SSH agent, `gpg`) run there.
	#[must_use]
	pub fn for_remote(&self) -> Self {
		let local = Self::default();
		Self {
			identity: self.identity.clone(),
			sign_commits: self.sign_commits,
			sign_tags: self.sign_tags,
			gpg_key: self.gpg_key.clone(),
			encoding: self.encoding,
			..local
		}
	}
}

impl Default for GitConfig {
	fn default() -> Self {
		Self {
			program:      String::from("git"),
			identity:     None,
			ssh:          Ssh { use_agent: true, private_key: String::new() },
			sign_commits: false,
			sign_tags:    false,
			gpg_program:  String::from("gpg"),
			gpg_key:      String::new(),
			encoding:     Encoding::Utf8,
		}
	}
}

/// A worktree and the settings to run git in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
	/// The worktree root (`git rev-parse --show-toplevel`).
	pub root:   PathBuf,
	/// Call settings.
	pub config: GitConfig,
}

impl Repo {
	/// An absolute path for repository-relative `path`.
	pub fn abs(&self, path: &str) -> PathBuf {
		self.root.join(path)
	}
}
