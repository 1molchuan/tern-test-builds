//! The checkout of its own a delegated chat works in (`tern agents start
//! --worktree BRANCH`): a linked git worktree on a new branch, beside the
//! repository's main one (`<main>.worktrees/<branch>`).
//!
//! It holds what is committed at its base, never the main checkout's changes,
//! and is the user's to merge and remove. A chat whose program starts again
//! before it had a session finds the one it made by [`MARK`].

use std::{
	fs, io,
	path::{Path, PathBuf},
	process::{Command, Stdio},
};

use stencil_i18n::{Arg, tr};

use crate::session::orchestration::ledger::Worktree;

/// The file in the worktree's git directory that says which chat made it.
const MARK: &str = "tern-chat";

/// What stands in a git directory while the user is in the middle of
/// something there.
const BUSY: [&str; 5] =
	["MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply"];

/// Makes `tree` for chat `chat` out of the repository `cwd` is in, and
/// returns the folder that is `cwd` there.
///
/// # Errors
/// Why not, to show: `cwd` is in no repository, one is in the middle of a
/// merge or rebase, the branch or its folder is there already, or git says so.
pub(super) fn open(cwd: &Path, tree: &Worktree, chat: &str) -> Result<PathBuf, String> {
	let branch = tree.branch.trim();
	if branch.starts_with('-') || git(cwd, &["check-ref-format", "--branch", branch]).is_err() {
		return Err(tr!("cli.acp_worktree.bad_branch", branch = Arg::display(&branch)));
	}
	let top = git(cwd, &["rev-parse", "--show-toplevel"])
		.map(PathBuf::from)
		.map_err(|_| tr!("cli.acp_worktree.no_repository", dir = Arg::display(&cwd.display())))?;
	let list = git(cwd, &["worktree", "list", "--porcelain"])?;
	let main = list
		.lines()
		.find_map(|line| line.strip_prefix("worktree "))
		.map_or_else(|| top.clone(), PathBuf::from);
	let name = main.file_name().unwrap_or_default().to_string_lossy();
	let folder = main
		.with_file_name(format!("{name}.worktrees"))
		.join(branch.replace(|c: char| !(c.is_alphanumeric() || "._-".contains(c)), "-"));
	let here = |folder: &Path| {
		// Where in the repository the parent works.
		let below = cwd.strip_prefix(&top).ok();
		below
			.filter(|below| !below.as_os_str().is_empty())
			.map(|below| folder.join(below))
			.filter(|dir| dir.is_dir())
			.unwrap_or_else(|| folder.to_owned())
	};
	if folder.exists() {
		let made = git(&folder, &["rev-parse", "--absolute-git-dir"])
			.is_ok_and(|dir| fs::read_to_string(Path::new(&dir).join(MARK)).is_ok_and(|m| m == chat));
		if made && !chat.is_empty() {
			return Ok(here(&folder));
		}
		return Err(tr!("cli.acp_worktree.folder_taken", dir = Arg::display(&folder.display())));
	}
	let dir = PathBuf::from(git(cwd, &["rev-parse", "--absolute-git-dir"])?);
	let unmerged = !git(cwd, &["ls-files", "--unmerged"])?.is_empty();
	if unmerged || BUSY.iter().any(|name| dir.join(name).exists()) {
		return Err(tr!("cli.acp_worktree.in_the_middle").into_owned());
	}
	let head = format!("refs/heads/{branch}");
	if git(cwd, &["show-ref", "--verify", "--quiet", &head]).is_ok() {
		return Err(tr!("cli.acp_worktree.branch_taken", branch = Arg::display(&branch)));
	}
	let base = tree.base.as_deref().unwrap_or("HEAD").trim();
	let commit = format!("{base}^{{commit}}");
	let commit = git(cwd, &["rev-parse", "--verify", "--quiet", "--end-of-options", &commit])
		.map_err(|_| tr!("cli.acp_worktree.no_base", base = Arg::display(&base)))?;
	let path = folder.to_string_lossy();
	git(cwd, &["worktree", "add", "--quiet", "-b", branch, &path, &commit])?;
	let marked = git(&folder, &["rev-parse", "--absolute-git-dir"])
		.and_then(|dir| fs::write(Path::new(&dir).join(MARK), chat).map_err(|e| e.to_string()));
	if let Err(error) = marked {
		tracing::warn!(%error, "cannot mark the worktree as the chat's");
	}
	Ok(here(&folder))
}

/// What `git ARGS` prints in `dir`, or what it says went wrong. It runs none
/// of the repository's hooks and asks nobody for anything.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
	let mut git = Command::new("git");
	stencil_os::console::windowless(&mut git)
		.args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"])
		.args(args)
		.current_dir(dir)
		.env("GIT_TERMINAL_PROMPT", "0")
		.stdin(Stdio::null());
	// The repository is the one `dir` is in, whatever Tern was started from.
	for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR"] {
		git.env_remove(name);
	}
	let out = git
		.output()
		.map_err(|error: io::Error| format!("git: {error}"))?;
	let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_end().to_owned();
	if out.status.success() {
		Ok(text(&out.stdout))
	} else {
		Err(text(&out.stderr))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn tree(branch: &str, base: Option<&str>) -> Worktree {
		Worktree { branch: branch.into(), base: base.map(str::to_owned) }
	}

	/// A repository with a commit, a folder `src` in it and a change nobody
	/// committed.
	fn repository(root: &Path) -> PathBuf {
		let repo = root.join("app");
		fs::create_dir_all(repo.join("src")).unwrap();
		fs::write(repo.join("src/a.txt"), "one").unwrap();
		git(&repo, &["init", "-q", "-b", "main"]).unwrap();
		git(&repo, &["add", "."]).unwrap();
		let commit = [
			"-c",
			"user.name=t",
			"-c",
			"user.email=t@t",
			"-c",
			"commit.gpgsign=false",
			"commit",
			"-qm",
			"one",
		];
		git(&repo, &commit).unwrap();
		fs::write(repo.join("src/a.txt"), "changed").unwrap();
		repo
	}

	#[test]
	fn a_chat_gets_a_clean_checkout_beside_the_repository_and_finds_it_again() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path().canonicalize().unwrap();
		let repo = repository(&root);
		let made =
			open(&repo.join("src"), &tree("fix/auth edge".replace(' ', "-").as_str(), None), "c1");
		let made = made.unwrap();
		assert_eq!(made, root.join("app.worktrees/fix-auth-edge/src"));
		assert_eq!(fs::read_to_string(made.join("a.txt")).unwrap(), "one");
		assert_eq!(git(&made, &["branch", "--show-current"]).unwrap(), "fix/auth-edge");
		// Its program started again; another chat's is told no.
		let again = |chat: &str| open(&repo, &tree("fix/auth-edge", None), chat);
		let found = again("c1").unwrap();
		assert_eq!(found, root.join("app.worktrees/fix-auth-edge"));
		// Agents file their sessions under the folder as it is written.
		assert!(found.to_string_lossy().ends_with("fix-auth-edge"));
		assert!(again("c2").is_err());
		// From inside it, the next one is the main checkout's neighbour too.
		let next = open(&made, &tree("next", Some("main")), "c3").unwrap();
		assert_eq!(next, root.join("app.worktrees/next/src"));
	}

	#[test]
	fn nothing_is_made_of_a_bad_name_a_taken_branch_or_a_merge_under_way() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path().canonicalize().unwrap();
		let repo = repository(&root);
		for (branch, base) in [
			("main", None),
			("--force", None),
			("a..b", None),
			("new", Some("nowhere")),
			("new", Some("--all")),
		] {
			assert!(open(&repo, &tree(branch, base), "c").is_err(), "{branch} {base:?}");
		}
		assert!(open(&root, &tree("new", None), "c").is_err(), "no repository");
		fs::write(repo.join(".git/MERGE_HEAD"), "x").unwrap();
		assert!(open(&repo, &tree("new", None), "c").is_err());
		assert!(!root.join("app.worktrees").exists());
	}
}
