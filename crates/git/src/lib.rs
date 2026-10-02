//! The UI-free git core of Tern's git blocks, through the `git` executable.
//!
//! Reading snapshots, diffs and files (`read`, `diff`), mutating the repository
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
pub mod cache;
pub mod diff;
pub mod fixture;
pub mod formatting;
pub mod graph;
pub mod lines;
pub mod model;
pub mod notes;
pub mod ops;
pub mod read;
pub mod repo;
pub mod repos;
pub mod settings;
pub mod stream;
pub mod undo;
mod waker;
pub mod worker;

pub use waker::Waker;

use std::{
	io::Write as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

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
	#[error("not a git repository: {}", .0.display())]
	NotRepo(PathBuf),
	/// A filesystem error outside git.
	#[error("{0}")]
	Io(#[from] std::io::Error),
	/// Input rejected before running git (an empty branch name, …).
	#[error("{0}")]
	Invalid(String),
	/// A Jujutsu workspace with no colocated git checkout.
	#[error("{} is a Jujutsu workspace without a colocated git checkout", .0.display())]
	PureJj(PathBuf),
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
	/// The worktree containing `dir` (its toplevel).
	pub fn open(dir: &Path, config: GitConfig) -> Result<Self, GitError> {
		if matches!(stencil_vcs::detect(dir), Ok(Some(stencil_vcs::Repo::Jj(_)))) {
			return Err(GitError::PureJj(dir.to_path_buf()));
		}
		let probe = Self { root: dir.to_path_buf(), config };
		let top = probe
			.git(&["rev-parse", "--show-toplevel"])
			.map_err(|_| GitError::NotRepo(dir.to_path_buf()))?;
		let top = top.trim();
		if top.is_empty() {
			return Err(GitError::NotRepo(dir.to_path_buf()));
		}
		Ok(Self { root: PathBuf::from(top), ..probe })
	}

	/// Runs `git <args>` and returns stdout, lossily decoded.
	pub fn git(&self, args: &[&str]) -> Result<String, GitError> {
		self
			.git_bytes(args, None)
			.map(|out| String::from_utf8_lossy(&out).into_owned())
	}

	/// Runs `git <args>` with `input` on stdin and returns stdout.
	pub fn git_bytes(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, GitError> {
		run(self.command(args), &self.config.program, args, input)
	}

	/// `git <args>` in this worktree with the call settings applied.
	pub fn command(&self, args: &[&str]) -> Command {
		let mut command = base_command(&self.config);
		command.arg("-C").arg(&self.root).args(args);
		command
	}

	/// Whether a Jujutsu workspace shares this worktree's root.
	pub fn vcs_kind(&self) -> VcsKind {
		match stencil_vcs::detect_for_display(&self.root) {
			Ok(Some(stencil_vcs::Repo::Jj(jj)))
				if std::fs::canonicalize(jj.root()).ok() == std::fs::canonicalize(&self.root).ok() =>
			{
				VcsKind::JjColocated
			},
			_ => VcsKind::Git,
		}
	}

	/// An in-process (gitoxide) handle on this worktree, opened fresh so it
	/// sees refs, config and the index as they are now.
	pub fn vcs(&self) -> Result<stencil_vcs::git::GitRepo, GitError> {
		Ok(stencil_vcs::git::GitRepo::require(&self.root)?)
	}

	/// An absolute path for repository-relative `path`.
	pub fn abs(&self, path: &str) -> PathBuf {
		self.root.join(path)
	}

	/// The repository's `.git` directory for this worktree
	/// (`git rev-parse --absolute-git-dir`).
	pub fn git_dir(&self) -> Result<PathBuf, GitError> {
		Ok(PathBuf::from(self.git(&["rev-parse", "--absolute-git-dir"])?.trim()))
	}
}

/// `git` with the environment of `config`, not yet bound to a directory
/// (`clone`, `init`).
pub fn base_command(config: &GitConfig) -> Command {
	let mut command = Command::new(&config.program);
	command
		.env("LC_ALL", "C")
		.env("GIT_TERMINAL_PROMPT", "0")
		.env("GIT_OPTIONAL_LOCKS", "0")
		.stdin(Stdio::null());
	if let Some(identity) = &config.identity {
		command
			.env("GIT_AUTHOR_NAME", &identity.name)
			.env("GIT_AUTHOR_EMAIL", &identity.email)
			.env("GIT_COMMITTER_NAME", &identity.name)
			.env("GIT_COMMITTER_EMAIL", &identity.email);
	}
	if !config.ssh.use_agent && !config.ssh.private_key.trim().is_empty() {
		let key = config.ssh.private_key.trim().replace('\'', "'\\''");
		command.env("GIT_SSH_COMMAND", format!("ssh -i '{key}' -o IdentitiesOnly=yes"));
	}
	if !config.gpg_program.trim().is_empty() && config.gpg_program != "gpg" {
		command.args(["-c", &format!("gpg.program={}", config.gpg_program.trim())]);
	}
	if !config.gpg_key.trim().is_empty() {
		command.args(["-c", &format!("user.signingkey={}", config.gpg_key.trim())]);
	}
	command
}

/// Runs `command` (whose arguments are `args`, for errors) to completion,
/// feeding `input` on stdin; returns stdout.
pub fn run(
	mut command: Command,
	program: &str,
	args: &[&str],
	input: Option<&[u8]>,
) -> Result<Vec<u8>, GitError> {
	command.stdout(Stdio::piped()).stderr(Stdio::piped());
	if input.is_some() {
		command.stdin(Stdio::piped());
	}
	let mut child = command
		.spawn()
		.map_err(|source| GitError::Spawn { program: program.to_owned(), source })?;
	if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
		let input = input.to_vec();
		// A writer thread keeps a large patch from deadlocking against output.
		std::thread::spawn(move || {
			let _ = stdin.write_all(&input);
		});
	}
	let output = child
		.wait_with_output()
		.map_err(|source| GitError::Spawn { program: program.to_owned(), source })?;
	if output.status.success() {
		return Ok(output.stdout);
	}
	let stderr = String::from_utf8_lossy(&output.stderr);
	let message = if stderr.trim().is_empty() {
		String::from_utf8_lossy(&output.stdout).trim().to_owned()
	} else {
		stderr.trim().to_owned()
	};
	Err(GitError::Failed { args: args.join(" "), code: output.status.code(), message })
}

/// The worktree containing `dir`, or `None` outside any repository.
pub fn discover(dir: &Path, config: &GitConfig) -> Option<PathBuf> {
	Repo::open(dir, config.clone()).ok().map(|repo| repo.root)
}
