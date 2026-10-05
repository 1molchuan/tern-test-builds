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
pub mod omp;
pub mod ops;
pub mod read;
pub mod repo;
pub mod repos;
pub mod settings;
pub mod stream;
pub mod undo;
mod waker;
mod wire;
pub mod worker;

use std::{
	io::Write as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	time::Instant,
};

use serde::{Deserialize, Serialize};
pub use waker::Waker;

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
		.detail.as_ref().map(|d| format!(": {d}")).unwrap_or_default()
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
	/// The worktree containing `dir` (its toplevel); [`GitError::NoGit`],
	/// running nothing, when no git runs.
	pub fn open(dir: &Path, config: GitConfig) -> Result<Self, GitError> {
		let _span = tracing::debug_span!("open_repo", dir = %dir.display()).entered();
		if matches!(stencil_vcs::detect(dir), Ok(Some(stencil_vcs::Repo::Jj(_)))) {
			return Err(GitError::PureJj(dir.to_path_buf()));
		}
		let probe = Self { root: dir.to_path_buf(), config };
		let top = probe
			.git(&["rev-parse", "--show-toplevel"])
			.map_err(|error| match error {
				GitError::Failed { message, .. } => refusal(dir, &message),
				other => other,
			})?;
		let top = top.trim();
		if top.is_empty() {
			return Err(GitError::NotRepo {
				path:   dir.to_path_buf(),
				detail: Some(String::from("a bare repository or a git directory has no worktree")),
			});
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
		run(self.command(args)?, &self.config.program, args, input)
	}

	/// `git <args>` in this worktree with the call settings applied
	/// ([`GitError::NoGit`] as [`base_command`]).
	pub fn command(&self, args: &[&str]) -> Result<Command, GitError> {
		let mut command = base_command(&self.config)?;
		command.arg("-C").arg(&self.root).args(args);
		Ok(command)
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
///
/// Plain `git` is the first on `PATH` that runs
/// ([`stencil_vcs::git::program`]), and [`GitError::NoGit`] when none does:
/// a git that does not run may hang rather than fail. Inherited variables
/// that would point it at another repository are gone
/// ([`stencil_vcs::git::AMBIENT_OVERRIDES`]).
pub fn base_command(config: &GitConfig) -> Result<Command, GitError> {
	let mut command = if config.program == "git" {
		Command::new(stencil_vcs::git::program::program().map_err(GitError::NoGit)?)
	} else {
		Command::new(&config.program)
	};
	for inherited in stencil_vcs::git::AMBIENT_OVERRIDES {
		command.env_remove(inherited);
	}
	windowless(&mut command)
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
	Ok(command)
}

/// Sets `command` to start without a console window: `CREATE_NO_WINDOW` on
/// Windows, where Tern (a GUI-subsystem program) would otherwise flash one
/// up for every git call; nothing elsewhere. What
/// `stencil_platform::console::windowless` does, inline since this crate
/// doesn't depend on stencil-platform.
#[cfg_attr(
	not(windows),
	expect(clippy::missing_const_for_fn, reason = "the Windows body sets creation flags")
)]
pub(crate) fn windowless(command: &mut Command) -> &mut Command {
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt as _;
		/// `CREATE_NO_WINDOW`.
		const CREATE_NO_WINDOW: u32 = 0x0800_0000;
		command.creation_flags(CREATE_NO_WINDOW);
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
	let _span = tracing::debug_span!("git", cmd = subcommand(args)).entered();
	let started = Instant::now();
	command.stdout(Stdio::piped()).stderr(Stdio::piped());
	if input.is_some() {
		command.stdin(Stdio::piped());
	}
	let mut child = command.spawn().map_err(|source| {
		tracing::warn!(program, cmd = subcommand(args), error = %source, "cannot start git");
		GitError::Spawn { program: program.to_owned(), source }
	})?;
	if let (Some(mut stdin), Some(input)) = (child.stdin.take(), input) {
		let input = input.to_vec();
		// A writer thread keeps a large patch from deadlocking against output.
		std::thread::Builder::new()
			.name(String::from("git-stdin"))
			.spawn(move || {
				// A git that exits before reading everything closes the pipe.
				if let Err(error) = stdin.write_all(&input) {
					tracing::debug!(error = %error, "git closed its input early");
				}
			})
			.expect("spawn the git input writer");
	}
	let output = child.wait_with_output().map_err(|source| {
		tracing::warn!(program, cmd = subcommand(args), error = %source, "cannot wait for git");
		GitError::Spawn { program: program.to_owned(), source }
	})?;
	log_exit(args, output.status.code(), output.stdout.len(), started);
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

/// Logs how a git call ended: its subcommand and our own flags (never
/// values: they carry messages, paths and URLs), exit code, output size and
/// duration.
pub(crate) fn log_exit(args: &[&str], code: Option<i32>, bytes: usize, started: Instant) {
	tracing::debug!(
		cmd = subcommand(args),
		flags = %flags(args),
		status = ?code,
		bytes,
		elapsed = ?started.elapsed(),
		"git finished"
	);
}

/// The git subcommand of `args`: the first word that is neither an option nor
/// the value of `-c`/`-C`. For logs only.
pub(crate) fn subcommand<'a>(args: &[&'a str]) -> &'a str {
	let mut args = args.iter();
	while let Some(&arg) = args.next() {
		if arg == "-c" || arg == "-C" {
			args.next();
		} else if !arg.starts_with('-') {
			return arg;
		}
	}
	""
}

/// The plain flags of `args` (`--amend`, `-f`), up to `--`: options without
/// a value attached, which is where messages, paths and URLs would be. For
/// logs only.
fn flags(args: &[&str]) -> String {
	let plain = |arg: &str| {
		let long = arg.strip_prefix("--").is_some_and(|name| {
			!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
		});
		let short = arg.len() == 2 && arg.starts_with('-') && arg.as_bytes()[1].is_ascii_alphabetic();
		long || short
	};
	args
		.iter()
		.copied()
		.take_while(|arg| *arg != "--")
		.filter(|arg| plain(arg))
		.collect::<Vec<_>>()
		.join(" ")
}

/// `text` with the credentials of any `scheme://user:password@host` URL
/// removed, for error messages that echo a remote.
pub(crate) fn redact(text: &str) -> String {
	let mut out = String::with_capacity(text.len());
	let mut rest = text;
	while let Some(at) = rest.find("://") {
		let (head, tail) = rest.split_at(at + 3);
		out.push_str(head);
		let end = tail
			.find(|c: char| c.is_whitespace() || matches!(c, '/' | '\'' | '"'))
			.unwrap_or(tail.len());
		rest = tail[..end].rfind('@').map_or(tail, |at| &tail[at + 1..]);
	}
	out.push_str(rest);
	out
}

/// The worktree containing `dir`; outside any repository, when git refuses
/// it, or when no git runs, why (naming `dir`).
pub fn discover(dir: &Path, config: &GitConfig) -> Result<PathBuf, String> {
	Repo::open(dir, config.clone())
		.map(|repo| repo.root)
		.map_err(|error| error.to_string())
}

/// Why `git rev-parse` in `dir` failed with `message` (git's stderr): not
/// in a repository (with what git added to that, such as the filesystem
/// boundary it stopped at), or a repository git refuses.
fn refusal(dir: &Path, message: &str) -> GitError {
	let lines: Vec<&str> = message
		.lines()
		.map(|line| {
			let line = line.trim();
			line.strip_prefix("fatal: ").unwrap_or(line)
		})
		.filter(|line| !line.is_empty())
		.collect();
	let path = dir.to_path_buf();
	match lines.split_first() {
		Some((first, rest)) if first.starts_with("not a git repository") => {
			GitError::NotRepo { path, detail: (!rest.is_empty()).then(|| rest.join(" ")) }
		},
		_ if lines.is_empty() => GitError::NotRepo { path, detail: None },
		_ => GitError::Refused { path, why: lines.join(" ") },
	}
}

#[cfg(test)]
mod tests {
	use std::process::Command;

	use super::*;

	/// Set on the re-executed child of
	/// [`with_no_git_that_runs_nothing_runs`]: the directory to look up from.
	#[cfg(unix)]
	const ENV_NO_GIT_DIR: &str = "STENCIL_GIT_TEST_NO_GIT_DIR";

	/// A fresh directory under the temp dir, gone when dropped.
	struct Scratch(PathBuf);

	impl Scratch {
		fn new(name: &str) -> Self {
			let dir = std::env::temp_dir().join(format!("git-open-{name}-{}", std::process::id()));
			let _ = std::fs::remove_dir_all(&dir);
			std::fs::create_dir_all(&dir).expect("temp dir");
			Self(dir)
		}

		fn git(&self, args: &[&str]) {
			let out = Command::new("git")
				.arg("-C")
				.arg(&self.0)
				.args(args)
				.output()
				.expect("git");
			assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
		}
	}

	impl Drop for Scratch {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	#[test]
	fn outside_a_repository_names_the_directory_looked_from() {
		let dir = Scratch::new("outside");
		let error = discover(&dir.0, &GitConfig::default()).expect_err("no repository");
		assert!(error.starts_with(&dir.0.display().to_string()), "{error}");
	}

	#[test]
	fn a_repository_git_refuses_says_why_rather_than_not_a_repository() {
		let dir = Scratch::new("refused");
		dir.git(&["init", "-q", "-b", "main"]);
		// What an older git says of a repository using a newer extension
		// (reftable refs, say).
		dir.git(&["config", "core.repositoryformatversion", "1"]);
		dir.git(&["config", "extensions.tomorrow", "true"]);
		let error = discover(&dir.0, &GitConfig::default()).expect_err("refused");
		assert!(error.contains(&dir.0.display().to_string()), "{error}");
		assert!(error.contains("tomorrow"), "git's reason: {error}");
		assert!(!error.contains("not inside a git repository"), "{error}");
	}

	#[test]
	fn a_refusal_keeps_gits_reason_on_one_line() {
		let dir = Path::new("/home/me/src/repo");
		let plain = "fatal: not a git repository (or any of the parent directories): .git\n";
		assert!(matches!(refusal(dir, plain), GitError::NotRepo { detail: None, .. }));
		let boundary = "fatal: not a git repository (or any parent up to mount point \
		                /home)\nStopping at filesystem boundary (GIT_DISCOVERY_ACROSS_FILESYSTEM \
		                not set).\n";
		let GitError::NotRepo { path, detail: Some(detail) } = refusal(dir, boundary) else {
			panic!("not a repository, with where git stopped");
		};
		assert_eq!(path, dir);
		assert!(detail.contains("GIT_DISCOVERY_ACROSS_FILESYSTEM"), "{detail}");
		let owner = "fatal: detected dubious ownership in repository at '/home/me/src/repo'\nTo add \
		             an exception for this directory, call:\n\n\tgit config --global --add \
		             safe.directory /home/me/src/repo\n";
		let GitError::Refused { path, why } = refusal(dir, owner) else {
			panic!("a repository git refuses is no missing one");
		};
		assert_eq!(path, dir);
		assert!(why.contains("safe.directory /home/me/src/repo"), "the fix git names: {why}");
		assert!(!why.contains('\n') && !why.contains("fatal:"), "{why}");
	}

	/// The only git on `PATH` fails `git --version` (the Xcode shim before
	/// its license is accepted) and hangs on anything else: discovery and
	/// `init` say no git runs, and run nothing. Which git runs is settled
	/// once per process, so this runs in a re-executed copy of the test
	/// binary with that `PATH`.
	#[cfg(unix)]
	#[test]
	fn with_no_git_that_runs_nothing_runs() {
		use std::{
			os::unix::fs::PermissionsExt as _,
			time::{Duration, Instant},
		};
		if let Some(dir) = std::env::var_os(ENV_NO_GIT_DIR) {
			let dir = PathBuf::from(dir);
			let error = discover(&dir, &GitConfig::default()).expect_err("no git runs");
			assert!(error.contains("license"), "why no git runs: {error}");
			let init = ops::init(&GitConfig::default(), &dir.join("fresh"), "main");
			assert!(matches!(init, Err(GitError::NoGit(_))), "{init:?}");
			return;
		}
		let dir = Scratch::new("no-git");
		let bin = dir.0.join("bin");
		std::fs::create_dir_all(&bin).expect("bin");
		let sleep = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
			.map(|path| path.join("sleep"))
			.find(|path| path.is_file())
			.unwrap_or_else(|| PathBuf::from("/bin/sleep"));
		let shim = format!(
			"#!/bin/sh\nif [ \"$1\" = --version ]; then\n\techo 'You have not agreed to the Xcode \
			 license agreements.' >&2\n\texit 69\nfi\nexec '{}' 600\n",
			sleep.display()
		);
		let git = bin.join("git");
		std::fs::write(&git, shim).expect("shim");
		std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).expect("chmod");
		let name = format!(
			"{}::with_no_git_that_runs_nothing_runs",
			module_path!()
				.split_once("::")
				.expect("crate-qualified module path")
				.1
		);
		let mut child = Command::new(std::env::current_exe().expect("test binary"))
			.args(["--exact", &name, "--nocapture", "--test-threads=1"])
			.env(ENV_NO_GIT_DIR, &dir.0)
			.env("PATH", &bin)
			.stdin(Stdio::null())
			.stdout(Stdio::piped())
			.stderr(Stdio::piped())
			.spawn()
			.expect("re-exec test binary");
		let deadline = Instant::now() + Duration::from_secs(60);
		while child.try_wait().expect("wait").is_none() {
			if Instant::now() >= deadline {
				let _ = child.kill();
				let _ = child.wait();
				panic!("hung running a git that does not run");
			}
			std::thread::sleep(Duration::from_millis(20));
		}
		let output = child.wait_with_output().expect("child output");
		assert!(
			output.status.success(),
			"{}{}",
			String::from_utf8_lossy(&output.stdout),
			String::from_utf8_lossy(&output.stderr)
		);
	}

	#[test]
	fn commands_drop_inherited_variables_that_point_git_elsewhere() {
		// A configured program: no `PATH` search, so this holds without git.
		let config =
			GitConfig { program: String::from("/usr/local/bin/git"), ..GitConfig::default() };
		let command = base_command(&config).expect("a configured program needs no search");
		let removed: Vec<_> = command
			.get_envs()
			.filter(|(_, value)| value.is_none())
			.map(|(key, _)| key.to_string_lossy().into_owned())
			.collect();
		for inherited in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
			assert!(removed.iter().any(|k| k == inherited), "{inherited} kept: {removed:?}");
		}
	}
}
