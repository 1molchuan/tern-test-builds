//! Repository mutations: every button, menu item and drop that changes the
//! repository is one [`Op`], run on the worker thread by [`execute`].

use std::path::{Path, PathBuf};

use crate::{
	GitConfig, GitError, Repo, base_command,
	model::{LfsOp, LineSel, Oid, OperationKind, PullMode, ResetMode, short},
	run,
	undo::{self, Record},
};

/// One repository mutation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Op {
	/// `git add` these paths (deletions and untracked files included).
	Stage(Vec<String>),
	/// Reset these index paths to `HEAD` (both paths of a rename).
	Unstage(Vec<String>),
	/// Stage every change.
	StageAll,
	/// Unstage everything.
	UnstageAll,
	/// Stage only the picked rows of a file's unstaged diff.
	StageLines {
		/// The file.
		path:  String,
		/// Picked rows.
		lines: Vec<LineSel>,
	},
	/// Unstage only the picked rows of a file's staged diff.
	UnstageLines {
		/// The file.
		path:  String,
		/// Picked rows.
		lines: Vec<LineSel>,
	},
	/// Stage one change of a file being edited: `hunk` is a unified-diff
	/// hunk (`@@ … @@` and its lines) against the file's index entry.
	StageHunk {
		/// The file.
		path: String,
		/// The hunk.
		hunk: String,
	},
	/// Revert only the picked rows of a file's unstaged diff in the worktree.
	DiscardLines {
		/// The file.
		path:  String,
		/// Picked rows.
		lines: Vec<LineSel>,
	},
	/// Stage picked lines of several files plus whole files in one go (AI
	/// staging: the accepted hunks and untracked or binary files).
	StageSelection {
		/// Per file, the lines to stage.
		lines: Vec<(String, Vec<LineSel>)>,
		/// Files staged whole.
		files: Vec<String>,
	},
	/// Restore worktree files from the index; untracked files are removed.
	Discard(Vec<String>),
	/// Remove a worktree file from disk.
	DeleteFile(String),
	/// `git stash push --include-untracked -- <path>`.
	StashFile(String),
	/// Append a pattern to the root `.gitignore` (once).
	Ignore(String),
	/// Commit the index.
	Commit {
		/// Subject line.
		summary: String,
		/// Body (may be empty).
		body:    String,
		/// Amend `HEAD`.
		amend:   bool,
		/// Push afterwards.
		push:    bool,
	},
	/// Rewrite `HEAD`'s message, keeping its tree and the index.
	Reword {
		/// Subject line.
		summary: String,
		/// Body.
		body:    String,
	},
	/// Check out a local branch, or create a tracking branch for a remote
	/// one (`origin/x` → local `x`).
	Checkout(String),
	/// Detach `HEAD` at a commit or tag.
	CheckoutDetached(String),
	/// Create a branch at a commit (`HEAD` when `None`) and check it out.
	CreateBranch {
		/// Name.
		name: String,
		/// Start point.
		at:   Option<Oid>,
	},
	/// Rename a local branch.
	RenameBranch {
		/// Old name.
		from: String,
		/// New name.
		to:   String,
	},
	/// Delete local branches in one go (none checked out in any worktree).
	DeleteBranches(Vec<String>),
	/// Delete a branch on its remote (`git push <remote> --delete <name>`).
	DeleteRemoteBranch {
		/// The remote.
		remote: String,
		/// Branch name on the remote.
		name:   String,
	},
	/// Fast-forward the current branch to a branch or tag.
	FastForward(String),
	/// Fast-forward local branch `target` to `source` (in place when it is
	/// not checked out).
	FastForwardTo {
		/// The ref to move to.
		source: String,
		/// The local branch to move.
		target: String,
	},
	/// Merge a branch or tag into the current branch.
	Merge(String),
	/// Rebase the current branch onto a branch.
	Rebase(String),
	/// `git rebase <target> <source>` (leaves `source` checked out).
	RebaseOnto {
		/// The branch to move.
		source: String,
		/// Its new base.
		target: String,
	},
	/// `git cherry-pick`.
	CherryPick(Oid),
	/// `git revert --no-edit`.
	Revert(Oid),
	/// `git reset --<mode>`.
	Reset {
		/// Target commit.
		to:   Oid,
		/// Mode.
		mode: ResetMode,
	},
	/// Create a tag (annotated when there is a message or it is signed).
	CreateTag {
		/// Name.
		name:    String,
		/// Commit.
		at:      Oid,
		/// Annotation message.
		message: Option<String>,
	},
	/// Delete a local tag.
	DeleteTag(String),
	/// Push a tag to a remote.
	PushTag {
		/// The remote.
		remote: String,
		/// Tag name.
		name:   String,
	},
	/// Stash tracked and untracked changes.
	Stash(Option<String>),
	/// Apply and drop a stash entry.
	StashPop(usize),
	/// Apply a stash entry, keeping it.
	StashApply(usize),
	/// Drop a stash entry.
	StashDrop(usize),
	/// `git fetch --all [--prune]`.
	Fetch {
		/// Prune stale remote-tracking branches.
		prune: bool,
	},
	/// Integrate the upstream.
	Pull(PullMode),
	/// Push the current branch to its upstream, or to `origin` setting the
	/// upstream.
	Push {
		/// `--force-with-lease`.
		force: bool,
	},
	/// Add a remote (with an optional distinct push URL) and fetch it.
	AddRemote {
		/// Name.
		name:     String,
		/// Fetch URL.
		url:      String,
		/// Push URL.
		push_url: Option<String>,
	},
	/// Remove a remote.
	RemoveRemote(String),
	/// Write `git format-patch -1 <id> --stdout` to a file.
	SavePatch {
		/// The commit.
		id:   Oid,
		/// Destination file.
		dest: PathBuf,
	},
	/// Continue the in-progress merge, rebase, cherry-pick or revert.
	Continue,
	/// Abort the in-progress merge, rebase, cherry-pick or revert.
	Abort,
	/// A `git lfs` subcommand.
	Lfs(LfsOp),
	/// `git lfs track <pattern>`.
	LfsTrack(String),
	/// `git lfs untrack <pattern>`.
	LfsUntrack(String),
	/// Write git-flow config and create the develop branch when missing.
	GitflowInit(Gitflow),
	/// `git sparse-checkout set` with newline- or space-separated paths.
	SparseSet(String),
	/// `git sparse-checkout disable`.
	SparseDisable,
	/// Undo a journal record.
	Undo(Record),
	/// Redo a journal record.
	Redo(Record),
}

/// git-flow branch names and prefixes (Preferences › Gitflow).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Gitflow {
	/// Production branch.
	pub main:    String,
	/// Integration branch.
	pub develop: String,
	/// Feature prefix (`feature/`).
	pub feature: String,
	/// Release prefix.
	pub release: String,
	/// Hotfix prefix.
	pub hotfix:  String,
}

impl Default for Gitflow {
	fn default() -> Self {
		Self {
			main:    String::from("main"),
			develop: String::from("develop"),
			feature: String::from("feature/"),
			release: String::from("release/"),
			hotfix:  String::from("hotfix/"),
		}
	}
}

/// What a successful [`Op`] reports.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
	/// Toast text (`Checked out main`).
	pub message: String,
	/// The journal record to push for undo, when the op is undoable.
	pub record:  Option<Record>,
}

/// Runs `op` in `repo`.
///
/// # Errors
/// The git error, with git's own message; validation failures (empty names,
/// deleting the checked-out branch) are [`GitError::Invalid`].
pub fn execute(repo: &Repo, op: &Op) -> Result<Outcome, GitError> {
	let _span = tracing::debug_span!("git_op", kind = kind(op)).entered();
	match op {
		Op::Stage(paths) => stage(repo, paths),
		Op::Unstage(paths) => unstage(repo, paths),
		Op::StageAll => simple(repo, &["add", "-A"], "Staged all changes"),
		Op::UnstageAll => simple(repo, &["reset", "-q"], "Unstaged all changes"),
		Op::StageLines { path, lines } => {
			crate::lines::stage(repo, path, lines)?;
			Ok(toast(format!("Staged {} in {path}", count(lines.len(), "line"))))
		},
		Op::StageHunk { path, hunk } => {
			crate::lines::stage_hunk(repo, path, hunk)?;
			Ok(toast(format!("Staged a change in {path}")))
		},
		Op::UnstageLines { path, lines } => {
			crate::lines::unstage(repo, path, lines)?;
			Ok(toast(format!("Unstaged {} in {path}", count(lines.len(), "line"))))
		},
		Op::DiscardLines { path, lines } => {
			crate::lines::discard(repo, path, lines)?;
			Ok(toast(format!("Discarded {} in {path}", count(lines.len(), "line"))))
		},
		Op::StageSelection { lines, files } => stage_selection(repo, lines, files),
		Op::Discard(paths) => discard(repo, paths),
		Op::DeleteFile(path) => delete_file(repo, path),
		Op::StashFile(path) => stash_file(repo, path),
		Op::Ignore(pattern) => ignore(repo, pattern),
		Op::Commit { summary, body, amend, push } => commit(repo, summary, body, *amend, *push),
		Op::Reword { summary, body } => reword(repo, summary, body),
		Op::Checkout(name) => checkout(repo, name),
		Op::CheckoutDetached(rev) => checkout_detached(repo, rev),
		Op::CreateBranch { name, at } => create_branch(repo, name, at.as_deref()),
		Op::RenameBranch { from, to } => rename_branch(repo, from, to),
		Op::DeleteBranches(names) => {
			let deleted = delete_branches(repo, names.iter().map(String::as_str))?;
			let message = match deleted.as_slice() {
				[] => String::from("Nothing to delete"),
				[(name, _)] => format!("Deleted {name}"),
				all => format!("Deleted {} branches", all.len()),
			};
			let record = (!deleted.is_empty()).then_some(Record::BranchDelete { branches: deleted });
			Ok(Outcome { message, record })
		},
		Op::DeleteRemoteBranch { remote, name } => {
			git(repo, &["push", remote, "--delete", name])?;
			Ok(toast(format!("Deleted {remote}/{name}")))
		},
		Op::FastForward(to) => {
			head_move(repo, &["merge", "--ff-only", to], "fast-forward", ResetMode::Hard)
		},
		Op::FastForwardTo { source, target } => fast_forward_to(repo, source, target),
		Op::Merge(from) => signed_move(repo, &["merge", "--no-edit"], from, "merge"),
		Op::Rebase(onto) => signed_move(repo, &["rebase"], onto, "rebase"),
		Op::RebaseOnto { source, target } => {
			git(repo, &["rebase", target, source])?;
			Ok(toast(format!("Rebased {source} onto {target}")))
		},
		Op::CherryPick(id) => signed_move(repo, &["cherry-pick"], id, "cherry-pick"),
		Op::Revert(id) => signed_move(repo, &["revert", "--no-edit"], id, "revert"),
		Op::Reset { to, mode } => {
			head_move(repo, &["reset", &format!("--{}", mode.as_str()), to], "reset", *mode)
		},
		Op::CreateTag { name, at, message } => create_tag(repo, name, at, message.as_deref()),
		Op::DeleteTag(name) => simple(repo, &["tag", "-d", name], &format!("Deleted tag {name}")),
		Op::PushTag { remote, name } => {
			let refspec = format!("refs/tags/{name}");
			simple(repo, &["push", remote, &refspec], &format!("Pushed tag {name} to {remote}"))
		},
		Op::Stash(message) => stash(repo, message.as_deref()),
		Op::StashPop(index) => stash_entry(repo, "pop", *index, "Popped"),
		Op::StashApply(index) => stash_entry(repo, "apply", *index, "Applied"),
		Op::StashDrop(index) => stash_entry(repo, "drop", *index, "Dropped"),
		Op::Fetch { prune } => fetch(repo, *prune),
		Op::Pull(mode) => pull(repo, *mode),
		Op::Push { force } => push(repo, *force),
		Op::AddRemote { name, url, push_url } => add_remote(repo, name, url, push_url.as_deref()),
		Op::RemoveRemote(name) => {
			simple(repo, &["remote", "remove", name], &format!("Removed remote {name}"))
		},
		Op::SavePatch { id, dest } => save_patch(repo, id, dest),
		Op::Continue => resume(repo, true),
		Op::Abort => resume(repo, false),
		Op::Lfs(op) => lfs(repo, *op),
		Op::LfsTrack(pattern) => lfs_pattern(repo, "track", pattern),
		Op::LfsUntrack(pattern) => lfs_pattern(repo, "untrack", pattern),
		Op::GitflowInit(flow) => gitflow_init(repo, flow),
		Op::SparseSet(paths) => sparse_set(repo, paths),
		Op::SparseDisable => {
			simple(repo, &["sparse-checkout", "disable"], "Disabled sparse checkout")
		},
		Op::Undo(record) => {
			undo::undo(repo, record)?;
			Ok(toast(record.undo_label()))
		},
		Op::Redo(record) => {
			undo::redo(repo, record)?;
			Ok(toast(record.redo_label()))
		},
	}
}

/// The name of `op`'s kind, for logs and profiles (its fields hold messages
/// and paths).
pub(crate) const fn kind(op: &Op) -> &'static str {
	match op {
		Op::Stage(_) => "stage",
		Op::Unstage(_) => "unstage",
		Op::StageAll => "stage_all",
		Op::UnstageAll => "unstage_all",
		Op::StageLines { .. } => "stage_lines",
		Op::StageHunk { .. } => "stage_hunk",
		Op::UnstageLines { .. } => "unstage_lines",
		Op::DiscardLines { .. } => "discard_lines",
		Op::StageSelection { .. } => "stage_selection",
		Op::Discard(_) => "discard",
		Op::DeleteFile(_) => "delete_file",
		Op::StashFile(_) => "stash_file",
		Op::Ignore(_) => "ignore",
		Op::Commit { .. } => "commit",
		Op::Reword { .. } => "reword",
		Op::Checkout(_) => "checkout",
		Op::CheckoutDetached(_) => "checkout_detached",
		Op::CreateBranch { .. } => "create_branch",
		Op::RenameBranch { .. } => "rename_branch",
		Op::DeleteBranches(_) => "delete_branches",
		Op::DeleteRemoteBranch { .. } => "delete_remote_branch",
		Op::FastForward(_) => "fast_forward",
		Op::FastForwardTo { .. } => "fast_forward_to",
		Op::Merge(_) => "merge",
		Op::Rebase(_) => "rebase",
		Op::RebaseOnto { .. } => "rebase_onto",
		Op::CherryPick(_) => "cherry_pick",
		Op::Revert(_) => "revert",
		Op::Reset { .. } => "reset",
		Op::CreateTag { .. } => "create_tag",
		Op::DeleteTag(_) => "delete_tag",
		Op::PushTag { .. } => "push_tag",
		Op::Stash(_) => "stash",
		Op::StashPop(_) => "stash_pop",
		Op::StashApply(_) => "stash_apply",
		Op::StashDrop(_) => "stash_drop",
		Op::Fetch { .. } => "fetch",
		Op::Pull(_) => "pull",
		Op::Push { .. } => "push",
		Op::AddRemote { .. } => "add_remote",
		Op::RemoveRemote(_) => "remove_remote",
		Op::SavePatch { .. } => "save_patch",
		Op::Continue => "continue",
		Op::Abort => "abort",
		Op::Lfs(_) => "lfs",
		Op::LfsTrack(_) => "lfs_track",
		Op::LfsUntrack(_) => "lfs_untrack",
		Op::GitflowInit(_) => "gitflow_init",
		Op::SparseSet(_) => "sparse_set",
		Op::SparseDisable => "sparse_disable",
		Op::Undo(_) => "undo",
		Op::Redo(_) => "redo",
	}
}

/// Creates a repository in `dir` (created when missing) on `default_branch`
/// (git's default when empty); returns its worktree root.
pub fn init(config: &GitConfig, dir: &Path, default_branch: &str) -> Result<PathBuf, GitError> {
	std::fs::create_dir_all(dir)?;
	let dir_arg = dir.to_string_lossy();
	let branch = default_branch.trim();
	let mut args = vec!["init"];
	if !branch.is_empty() {
		args.extend(["-b", branch]);
	}
	args.extend(["--", &dir_arg]);
	let mut command = base_command(config)?;
	command.args(&args);
	run(command, &config.program, &args, None)?;
	Ok(Repo::open(dir, config.clone())?.root)
}

/// Clones `url` into `dest`; returns the new worktree root.
pub fn clone(config: &GitConfig, url: &str, dest: &Path) -> Result<PathBuf, GitError> {
	let url = required(url, "clone URL")?;
	let dest_arg = dest.to_string_lossy();
	let args = ["clone", "--", url, &dest_arg];
	let mut command = base_command(config)?;
	command.args(args);
	run(command, &config.program, &args, None)?;
	Ok(Repo::open(dest, config.clone())?.root)
}

/// The commit `spec` resolves to (tags peeled), `None` when it does not
/// resolve (a missing ref, an unborn `HEAD`).
pub(crate) fn rev(repo: &Repo, spec: &str) -> Result<Option<Oid>, GitError> {
	let peeled = format!("{spec}^{{commit}}");
	match repo.git(&["rev-parse", "--verify", "-q", &peeled]) {
		Ok(out) => Ok(Some(out.trim().to_owned())),
		Err(GitError::Failed { .. }) => Ok(None),
		Err(error) => Err(error),
	}
}

/// The checked-out branch (also when unborn), `None` when detached.
pub(crate) fn current_branch(repo: &Repo) -> Result<Option<String>, GitError> {
	match repo.git(&["symbolic-ref", "-q", "--short", "HEAD"]) {
		Ok(out) => Ok(Some(out.trim().to_owned()).filter(|name| !name.is_empty())),
		Err(GitError::Failed { .. }) => Ok(None),
		Err(error) => Err(error),
	}
}

/// What `HEAD` names: the branch, or the commit id when detached.
pub(crate) fn head_ref(repo: &Repo) -> Result<String, GitError> {
	if let Some(branch) = current_branch(repo)? {
		return Ok(branch);
	}
	rev(repo, "HEAD")?.ok_or_else(|| GitError::Invalid(String::from("HEAD does not resolve")))
}

/// What `HEAD` named before a change, for its undo record; `None` (and no
/// undo) when it cannot be read.
fn previous_head(repo: &Repo) -> Option<String> {
	head_ref(repo)
		.inspect_err(|error| {
			tracing::warn!(error = %error, "cannot read HEAD; this change cannot be undone");
		})
		.ok()
}

/// Whether local branch `name` exists.
pub(crate) fn local_exists(repo: &Repo, name: &str) -> Result<bool, GitError> {
	let full = format!("refs/heads/{name}");
	exists(repo, &full)
}

/// Checks out local branch `name`, or detaches at `name` when no such branch
/// exists (a commit id recorded from a detached `HEAD`).
pub(crate) fn switch_to(repo: &Repo, name: &str) -> Result<(), GitError> {
	if local_exists(repo, name)? {
		git(repo, &["switch", name])?;
	} else {
		git(repo, &["switch", "--detach", name])?;
	}
	Ok(())
}

/// Runs `git <args>` with editors disabled (continue, merge commits take
/// git's prepared message).
pub(crate) fn git(repo: &Repo, args: &[&str]) -> Result<String, GitError> {
	git_input(repo, args, None)
}

/// [`git`] with `input` on stdin.
pub(crate) fn git_input(
	repo: &Repo,
	args: &[&str],
	input: Option<&[u8]>,
) -> Result<String, GitError> {
	let mut command = repo.command(args)?;
	command.env("GIT_EDITOR", "true");
	let out = run(command, &repo.config.program, args, input)?;
	Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Whether the full ref `name` exists.
fn exists(repo: &Repo, name: &str) -> Result<bool, GitError> {
	match repo.git(&["show-ref", "--verify", "-q", name]) {
		Ok(_) => Ok(true),
		Err(GitError::Failed { .. }) => Ok(false),
		Err(error) => Err(error),
	}
}

/// The value of config `key`, `None` when unset.
fn config_value(repo: &Repo, key: &str) -> Result<Option<String>, GitError> {
	match repo.git(&["config", "--get", key]) {
		Ok(out) => Ok(Some(out.trim().to_owned()).filter(|value| !value.is_empty())),
		Err(GitError::Failed { code: Some(1), .. }) => Ok(None),
		Err(error) => Err(error),
	}
}

/// An outcome without an undo record.
fn toast(message: impl Into<String>) -> Outcome {
	Outcome { message: message.into(), record: None }
}

/// Runs `args` and reports `message`.
fn simple(repo: &Repo, args: &[&str], message: &str) -> Result<Outcome, GitError> {
	git(repo, args)?;
	Ok(toast(message))
}

/// `n` with `noun`, pluralised (`1 file`, `3 files`).
fn count(n: usize, noun: &str) -> String {
	if n == 1 {
		format!("1 {noun}")
	} else {
		format!("{n} {noun}s")
	}
}

/// `value` trimmed, or [`GitError::Invalid`] naming `what` when empty.
fn required<'a>(value: &'a str, what: &str) -> Result<&'a str, GitError> {
	let value = value.trim();
	if value.is_empty() {
		return Err(GitError::Invalid(format!("the {what} is empty")));
	}
	Ok(value)
}

/// Rejects names git would not accept as `refs/<kind>/<name>`.
fn ref_name<'a>(repo: &Repo, name: &'a str, kind: &str) -> Result<&'a str, GitError> {
	let name = required(name, &format!("{kind} name"))?;
	let full = format!("refs/{kind}s/{name}");
	if repo.git(&["check-ref-format", &full]).is_err() || name.starts_with('-') {
		return Err(GitError::Invalid(format!("'{name}' is not a valid {kind} name")));
	}
	Ok(name)
}

/// `summary`, a blank line and `body`: the message fed to `commit -F -`.
fn commit_message(summary: &str, body: &str) -> Result<String, GitError> {
	let summary = required(summary, "commit summary")?;
	let body = body.trim();
	Ok(if body.is_empty() {
		format!("{summary}\n")
	} else {
		format!("{summary}\n\n{body}\n")
	})
}

/// `args` then `--` and `paths`, with pathspec magic off so names are
/// literal.
fn with_paths<'a>(args: &[&'a str], paths: &'a [String]) -> Vec<&'a str> {
	let mut all = vec!["--literal-pathspecs"];
	all.extend_from_slice(args);
	all.push("--");
	all.extend(paths.iter().map(String::as_str));
	all
}

/// `git add -A` for `paths`.
fn stage(repo: &Repo, paths: &[String]) -> Result<Outcome, GitError> {
	if paths.is_empty() {
		return Ok(toast("Nothing to stage"));
	}
	git(repo, &with_paths(&["add", "-A"], paths))?;
	Ok(toast(format!("Staged {}", count(paths.len(), "file"))))
}

/// Stages each file's picked lines, then the whole `files`.
fn stage_selection(
	repo: &Repo,
	lines: &[(String, Vec<LineSel>)],
	files: &[String],
) -> Result<Outcome, GitError> {
	for (path, picks) in lines {
		crate::lines::stage(repo, path, picks)?;
	}
	if !files.is_empty() {
		git(repo, &with_paths(&["add", "-A"], files))?;
	}
	let touched = lines.len() + files.len();
	Ok(toast(format!("Staged changes in {}", count(touched, "file"))))
}

/// Resets the index entries of `paths` to `HEAD` (to nothing while unborn).
fn unstage(repo: &Repo, paths: &[String]) -> Result<Outcome, GitError> {
	if paths.is_empty() {
		return Ok(toast("Nothing to unstage"));
	}
	if rev(repo, "HEAD")?.is_some() {
		git(repo, &with_paths(&["reset", "-q"], paths))?;
	} else {
		git(repo, &with_paths(&["rm", "--cached", "-r", "-q", "--ignore-unmatch"], paths))?;
	}
	Ok(toast(format!("Unstaged {}", count(paths.len(), "file"))))
}

/// Restores tracked `paths` from the index and removes untracked ones.
fn discard(repo: &Repo, paths: &[String]) -> Result<Outcome, GitError> {
	if paths.is_empty() {
		return Ok(toast("Nothing to discard"));
	}
	let listed = git(repo, &with_paths(&["ls-files", "-z"], paths))?;
	let indexed: rustc_hash::FxHashSet<&str> =
		listed.split('\0').filter(|p| !p.is_empty()).collect();
	let (tracked, untracked): (Vec<String>, Vec<String>) = paths
		.iter()
		.cloned()
		.partition(|path| indexed.contains(path.trim_end_matches('/')));
	if !tracked.is_empty() {
		git(repo, &with_paths(&["checkout", "-q"], &tracked))?;
	}
	for path in &untracked {
		remove_path(&repo.abs(path))?;
	}
	Ok(toast(format!("Discarded changes in {}", count(paths.len(), "file"))))
}

/// Removes a file, symlink or directory tree; a missing path is fine.
fn remove_path(path: &Path) -> Result<(), GitError> {
	let result = match std::fs::symlink_metadata(path) {
		Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(path),
		Ok(_) => std::fs::remove_file(path),
		Err(error) => Err(error),
	};
	match result {
		Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
		_ => Ok(()),
	}
}

/// Deletes a worktree file.
fn delete_file(repo: &Repo, path: &str) -> Result<Outcome, GitError> {
	let path = required(path, "path")?;
	std::fs::remove_file(repo.abs(path))?;
	Ok(toast(format!("Deleted {path}")))
}

/// Stashes one path, tracked or untracked, leaving every other change.
fn stash_file(repo: &Repo, path: &str) -> Result<Outcome, GitError> {
	let path = required(path, "path")?;
	let paths = [path.to_owned()];
	git(repo, &with_paths(&["stash", "push", "--include-untracked"], &paths))?;
	Ok(toast(format!("Stashed {path}")))
}

/// Appends `pattern` to the root `.gitignore` unless a line already equals it.
fn ignore(repo: &Repo, pattern: &str) -> Result<Outcome, GitError> {
	let pattern = required(pattern, "ignore pattern")?;
	let file = repo.abs(".gitignore");
	let mut content = match std::fs::read_to_string(&file) {
		Ok(content) => content,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
		Err(error) => return Err(error.into()),
	};
	if content.lines().any(|line| line.trim() == pattern) {
		return Ok(toast(format!("{pattern} is already ignored")));
	}
	if !content.is_empty() && !content.ends_with('\n') {
		content.push('\n');
	}
	content.push_str(pattern);
	content.push('\n');
	std::fs::write(&file, content)?;
	Ok(toast(format!("Ignored {pattern}")))
}

/// Commits (or amends) the index, then pushes when asked.
fn commit(
	repo: &Repo,
	summary: &str,
	body: &str,
	amend: bool,
	push_after: bool,
) -> Result<Outcome, GitError> {
	let message = commit_message(summary, body)?;
	let before = rev(repo, "HEAD")?;
	let mut args = vec!["commit", "-F", "-"];
	if amend {
		args.push("--amend");
	}
	if repo.config.sign_commits {
		args.push("-S");
	}
	git_input(repo, &args, Some(message.as_bytes()))?;
	let label = if amend { "amend" } else { "commit" };
	let mut outcome = recorded(repo, before, label, ResetMode::Soft)?;
	outcome.message = format!(
		"{} {}",
		if amend { "Amended" } else { "Committed" },
		rev(repo, "HEAD")?.as_deref().map_or("", short)
	);
	if push_after {
		outcome.message = match push(repo, false) {
			Ok(_) => format!("{} and pushed", outcome.message),
			Err(error) => format!("{}, but the push failed: {error}", outcome.message),
		};
	}
	Ok(outcome)
}

/// Rewrites `HEAD`'s message only: `--only` without paths keeps staged
/// changes out of the amended commit.
fn reword(repo: &Repo, summary: &str, body: &str) -> Result<Outcome, GitError> {
	let message = commit_message(summary, body)?;
	let before = rev(repo, "HEAD")?;
	if before.is_none() {
		return Err(GitError::Invalid(String::from("there is no commit to reword")));
	}
	let mut args = vec!["commit", "--amend", "--only", "--allow-empty", "-F", "-"];
	if repo.config.sign_commits {
		args.push("-S");
	}
	git_input(repo, &args, Some(message.as_bytes()))?;
	let mut outcome = recorded(repo, before, "reword", ResetMode::Soft)?;
	outcome.message = String::from("Reworded HEAD");
	Ok(outcome)
}

/// An outcome recording `HEAD`'s move from `before` to where it is now,
/// when it moved.
fn recorded(
	repo: &Repo,
	before: Option<Oid>,
	label: &str,
	mode: ResetMode,
) -> Result<Outcome, GitError> {
	let after = rev(repo, "HEAD")?;
	let record = match (before, after) {
		(Some(before), Some(after)) if before != after => {
			Some(Record::Head { before, after, mode, label: label.to_owned() })
		},
		_ => None,
	};
	let message = match &record {
		Some(Record::Head { after, .. }) => format!("{} → {}", capitalized(label), short(after)),
		_ => format!("{}: already up to date", capitalized(label)),
	};
	Ok(Outcome { message, record })
}

/// `label` with its first letter uppercased.
fn capitalized(label: &str) -> String {
	let mut chars = label.chars();
	chars
		.next()
		.map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// Runs `args`, recording `HEAD`'s move under `label` with `mode`.
fn head_move(
	repo: &Repo,
	args: &[&str],
	label: &str,
	mode: ResetMode,
) -> Result<Outcome, GitError> {
	let before = rev(repo, "HEAD")?;
	git(repo, args)?;
	recorded(repo, before, label, mode)
}

/// [`head_move`] (hard) for `args`, `-S` when signing commits, then `rev`.
fn signed_move(repo: &Repo, args: &[&str], rev: &str, label: &str) -> Result<Outcome, GitError> {
	let mut all = args.to_vec();
	if repo.config.sign_commits {
		all.push("-S");
	}
	all.push(rev);
	head_move(repo, &all, label, ResetMode::Hard)
}

/// Checks out a local branch, or the local branch tracking remote branch
/// `name` (created when missing).
fn checkout(repo: &Repo, name: &str) -> Result<Outcome, GitError> {
	let name = required(name, "branch name")?;
	let previous = previous_head(repo);
	let target = if local_exists(repo, name)? {
		git(repo, &["switch", name])?;
		name.to_owned()
	} else if let Some(local) = remote_branch_local(repo, name)? {
		if local_exists(repo, &local)? {
			git(repo, &["switch", &local])?;
		} else {
			git(repo, &["switch", "-c", &local, "--track", name])?;
		}
		local
	} else {
		return Err(GitError::Invalid(format!("no branch named {name}")));
	};
	let message = format!("Checked out {target}");
	let record = previous.map(|previous| Record::Checkout { previous, target });
	Ok(Outcome { message, record })
}

/// The local name for remote-tracking branch `name` (`origin/x` → `x`),
/// `None` when `name` is not one.
fn remote_branch_local(repo: &Repo, name: &str) -> Result<Option<String>, GitError> {
	if !exists(repo, &format!("refs/remotes/{name}"))? {
		return Ok(None);
	}
	let remotes = repo.git(&["remote"])?;
	let local = remotes
		.lines()
		.map(str::trim)
		.filter_map(|remote| name.strip_prefix(remote)?.strip_prefix('/'))
		.min_by_key(|local| local.len())
		.map(str::to_owned);
	Ok(local)
}

/// Detaches `HEAD` at `rev`.
fn checkout_detached(repo: &Repo, rev_spec: &str) -> Result<Outcome, GitError> {
	let rev_spec = required(rev_spec, "commit")?;
	let previous = previous_head(repo);
	git(repo, &["switch", "--detach", rev_spec])?;
	let target = head_ref(repo)?;
	let message = format!("Checked out {} (detached)", short(&target));
	let record = previous.map(|previous| Record::Checkout { previous, target });
	Ok(Outcome { message, record })
}

/// Creates branch `name` at `at` (or `HEAD`) and checks it out.
fn create_branch(repo: &Repo, name: &str, at: Option<&str>) -> Result<Outcome, GitError> {
	let name = ref_name(repo, name, "branch")?;
	let previous = previous_head(repo);
	let mut args = vec!["switch", "-c", name];
	args.extend(at);
	git(repo, &args)?;
	let record = match (previous, rev(repo, "HEAD")?) {
		(Some(previous), Some(target)) => {
			Some(Record::BranchCreate { branch: name.to_owned(), target, previous })
		},
		_ => None,
	};
	Ok(Outcome { message: format!("Created and checked out {name}"), record })
}

/// Renames local branch `from` to `to`.
fn rename_branch(repo: &Repo, from: &str, to: &str) -> Result<Outcome, GitError> {
	let from = required(from, "branch name")?;
	let to = ref_name(repo, to, "branch")?;
	git(repo, &["branch", "-m", from, to])?;
	Ok(Outcome {
		message: format!("Renamed {from} → {to}"),
		record:  Some(Record::BranchRename { from: from.to_owned(), to: to.to_owned() }),
	})
}

/// Deletes local branches `names` (merged or not) in one `git branch -D`;
/// returns each deleted branch with its tip, in `names` order.
///
/// Every name is checked first, so a refusal deletes nothing (git itself
/// would delete the others and fail on the refused one).
///
/// # Errors
/// [`GitError::Invalid`] for an empty name, a missing branch, or one checked
/// out in any worktree (this one included); the git error.
pub(crate) fn delete_branches<'a>(
	repo: &Repo,
	names: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<(String, Oid)>, GitError> {
	let names = names
		.into_iter()
		.map(|name| required(name, "branch name"))
		.collect::<Result<Vec<_>, _>>()?;
	if names.is_empty() {
		return Ok(Vec::new());
	}
	let held = crate::read::checked_out(repo)?;
	if let Some(name) = names.iter().find(|name| held.iter().any(|h| h == *name)) {
		return Err(GitError::Invalid(format!("cannot delete {name}: it is checked out")));
	}
	// One `for-each-ref` for every tip: a pattern also matches the refs under
	// it (`refs/heads/a` → `refs/heads/a/b`), so lookups are exact.
	let patterns: Vec<String> = names
		.iter()
		.map(|name| format!("refs/heads/{name}"))
		.collect();
	let mut args = vec!["for-each-ref", "--format=%(refname) %(objectname)"];
	args.extend(patterns.iter().map(String::as_str));
	let out = repo.git(&args)?;
	let tips: Vec<(&str, &str)> = out
		.lines()
		.filter_map(|line| line.strip_prefix("refs/heads/")?.split_once(' '))
		.collect();
	let deleted = names
		.iter()
		.map(|&name| {
			tips
				.iter()
				.find(|(branch, _)| *branch == name)
				.map(|(_, tip)| (name.to_owned(), (*tip).to_owned()))
				.ok_or_else(|| GitError::Invalid(format!("no branch named {name}")))
		})
		.collect::<Result<Vec<_>, _>>()?;
	let mut args = vec!["branch", "-D", "--"];
	args.extend(&names);
	git(repo, &args)?;
	Ok(deleted)
}

/// Fast-forwards local branch `target` to `source`: a merge when `target` is
/// checked out, else an in-place `git fetch . source:target`.
fn fast_forward_to(repo: &Repo, source: &str, target: &str) -> Result<Outcome, GitError> {
	let source = required(source, "source")?;
	let target = required(target, "branch name")?;
	if current_branch(repo)?.as_deref() == Some(target) {
		return head_move(repo, &["merge", "--ff-only", source], "fast-forward", ResetMode::Hard);
	}
	let full = repo.git(&["rev-parse", "--symbolic-full-name", source])?;
	let full = Some(full.trim())
		.filter(|full| !full.is_empty())
		.unwrap_or(source);
	let refspec = format!("{full}:refs/heads/{target}");
	git(repo, &["fetch", ".", &refspec])?;
	Ok(toast(format!("Fast-forwarded {target} to {source}")))
}

/// Creates a lightweight, annotated or (per [`GitConfig::sign_tags`])
/// signed tag.
fn create_tag(
	repo: &Repo,
	name: &str,
	at: &str,
	message: Option<&str>,
) -> Result<Outcome, GitError> {
	let name = ref_name(repo, name, "tag")?;
	let at = required(at, "commit")?;
	let message = message.map(str::trim).filter(|message| !message.is_empty());
	let mut args = vec!["tag"];
	if repo.config.sign_tags {
		args.extend(["-s", "-m", message.unwrap_or(name)]);
	} else if let Some(message) = message {
		args.extend(["-a", "-m", message]);
	}
	args.extend([name, at]);
	git(repo, &args)?;
	Ok(toast(format!("Created tag {name}")))
}

/// Stashes tracked and untracked changes.
fn stash(repo: &Repo, message: Option<&str>) -> Result<Outcome, GitError> {
	let mut args = vec!["stash", "push", "--include-untracked"];
	let message = message.map(str::trim).filter(|message| !message.is_empty());
	if let Some(message) = message {
		args.extend(["-m", message]);
	}
	let out = git(repo, &args)?;
	if out.contains("No local changes to save") {
		return Ok(toast("No local changes to stash"));
	}
	Ok(toast("Stashed changes"))
}

/// `git stash <verb> stash@{index}`.
fn stash_entry(repo: &Repo, verb: &str, index: usize, past: &str) -> Result<Outcome, GitError> {
	let entry = format!("stash@{{{index}}}");
	git(repo, &["stash", verb, &entry])?;
	Ok(toast(format!("{past} {entry}")))
}

/// `git fetch --all [--prune]`.
fn fetch(repo: &Repo, prune: bool) -> Result<Outcome, GitError> {
	let mut args = vec!["fetch", "--all"];
	if prune {
		args.push("--prune");
	}
	simple(repo, &args, "Fetched all remotes")
}

/// Integrates the upstream per `mode`.
fn pull(repo: &Repo, mode: PullMode) -> Result<Outcome, GitError> {
	let flags: &[&str] = match mode {
		PullMode::FetchAll => return fetch(repo, false),
		PullMode::FastForward => &["--ff", "--no-edit"],
		PullMode::FastForwardOnly => &["--ff-only"],
		PullMode::Rebase => &["--rebase"],
	};
	let mut args = vec!["pull"];
	args.extend_from_slice(flags);
	if repo.config.sign_commits && mode != PullMode::FastForwardOnly {
		args.push("-S");
	}
	head_move(repo, &args, "pull", ResetMode::Hard)
}

/// Pushes the current branch to its upstream, or to the default remote
/// under the same name, setting the upstream.
fn push(repo: &Repo, force: bool) -> Result<Outcome, GitError> {
	let branch = current_branch(repo)?
		.ok_or_else(|| GitError::Invalid(String::from("HEAD is detached: nothing to push")))?;
	let remote = config_value(repo, &format!("branch.{branch}.remote"))?;
	let merge = config_value(repo, &format!("branch.{branch}.merge"))?;
	let mut args = vec![String::from("push")];
	if force {
		args.push(String::from("--force-with-lease"));
	}
	let remote = match (remote, merge) {
		(Some(remote), Some(merge)) if remote != "." => {
			args.extend([remote.clone(), format!("HEAD:{merge}")]);
			remote
		},
		_ => {
			let remote = default_remote(repo)?;
			args.extend([String::from("-u"), remote.clone(), format!("HEAD:refs/heads/{branch}")]);
			remote
		},
	};
	let args: Vec<&str> = args.iter().map(String::as_str).collect();
	simple(repo, &args, &format!("Pushed {branch} to {remote}"))
}

/// `origin`, else the only remote.
fn default_remote(repo: &Repo) -> Result<String, GitError> {
	let remotes = repo.git(&["remote"])?;
	let remotes: Vec<&str> = remotes
		.lines()
		.map(str::trim)
		.filter(|r| !r.is_empty())
		.collect();
	match remotes.as_slice() {
		_ if remotes.contains(&"origin") => Ok(String::from("origin")),
		[only] => Ok((*only).to_owned()),
		[] => Err(GitError::Invalid(String::from("no remote is configured"))),
		_ => Err(GitError::Invalid(String::from("no upstream and no remote named origin"))),
	}
}

/// The current branch's upstream remote, else [`default_remote`].
fn upstream_remote(repo: &Repo) -> Result<String, GitError> {
	if let Some(branch) = current_branch(repo)?
		&& let Some(remote) = config_value(repo, &format!("branch.{branch}.remote"))?
		&& remote != "."
	{
		return Ok(remote);
	}
	default_remote(repo)
}

/// Adds remote `name` (with a distinct push URL when given) and fetches it.
fn add_remote(
	repo: &Repo,
	name: &str,
	url: &str,
	push_url: Option<&str>,
) -> Result<Outcome, GitError> {
	let name = required(name, "remote name")?;
	let url = required(url, "remote URL")?;
	git(repo, &["remote", "add", name, url])?;
	if let Some(push_url) = push_url.map(str::trim).filter(|url| !url.is_empty()) {
		git(repo, &["remote", "set-url", "--push", name, push_url])?;
	}
	git(repo, &["fetch", name])?;
	Ok(toast(format!("Added remote {name}")))
}

/// Writes commit `id` as a mailbox patch to `dest`.
fn save_patch(repo: &Repo, id: &str, dest: &Path) -> Result<Outcome, GitError> {
	let id = required(id, "commit")?;
	let patch = repo.git_bytes(&["format-patch", "-1", id, "--stdout"], None)?;
	std::fs::write(dest, patch)?;
	Ok(toast(format!("Saved patch to {}", dest.display())))
}

/// The operation git is in the middle of, from the marker files in the git
/// directory.
fn in_progress(repo: &Repo) -> Result<Option<OperationKind>, GitError> {
	let dir = repo.git_dir()?;
	let kind = if dir.join("rebase-merge").is_dir() || dir.join("rebase-apply").is_dir() {
		Some(OperationKind::Rebase)
	} else if dir.join("MERGE_HEAD").is_file() {
		Some(OperationKind::Merge)
	} else if dir.join("CHERRY_PICK_HEAD").is_file() {
		Some(OperationKind::CherryPick)
	} else if dir.join("REVERT_HEAD").is_file() {
		Some(OperationKind::Revert)
	} else {
		None
	};
	Ok(kind)
}

/// Continues (`proceed`) or aborts the in-progress operation.
fn resume(repo: &Repo, proceed: bool) -> Result<Outcome, GitError> {
	let kind = in_progress(repo)?.ok_or_else(|| {
		GitError::Invalid(String::from("no merge, rebase, cherry-pick or revert is in progress"))
	})?;
	let name = kind.as_str();
	if !proceed {
		git(repo, &[name, "--abort"])?;
		return Ok(toast(format!("Aborted {name}")));
	}
	if kind == OperationKind::Merge {
		let mut args = vec!["commit", "--no-edit"];
		if repo.config.sign_commits {
			args.push("-S");
		}
		git(repo, &args)?;
	} else {
		git(repo, &[name, "--continue"])?;
	}
	Ok(toast(format!("Continued {name}")))
}

/// `git lfs <op>` (`push --all` to the upstream remote).
fn lfs(repo: &Repo, op: LfsOp) -> Result<Outcome, GitError> {
	let message = format!("git lfs {} finished", op.as_str());
	if op == LfsOp::Push {
		let remote = upstream_remote(repo)?;
		return simple(repo, &["lfs", "push", "--all", &remote], &message);
	}
	simple(repo, &["lfs", op.as_str()], &message)
}

/// `git lfs track|untrack <pattern>`.
fn lfs_pattern(repo: &Repo, verb: &str, pattern: &str) -> Result<Outcome, GitError> {
	let pattern = required(pattern, "LFS pattern")?;
	let message = format!("LFS {verb}ed {pattern}");
	simple(repo, &["lfs", verb, pattern], &message)
}

/// Writes the git-flow config and creates the develop branch (at the main
/// branch, else `HEAD`) when missing.
fn gitflow_init(repo: &Repo, flow: &Gitflow) -> Result<Outcome, GitError> {
	let main = required(&flow.main, "main branch")?;
	let develop = ref_name(repo, &flow.develop, "branch")?;
	for (key, value) in [
		("gitflow.branch.master", main),
		("gitflow.branch.develop", develop),
		("gitflow.prefix.feature", flow.feature.trim()),
		("gitflow.prefix.release", flow.release.trim()),
		("gitflow.prefix.hotfix", flow.hotfix.trim()),
	] {
		git(repo, &["config", key, value])?;
	}
	if !local_exists(repo, develop)? {
		let start = if local_exists(repo, main)? {
			main
		} else {
			"HEAD"
		};
		if rev(repo, start)?.is_none() {
			return Err(GitError::Invalid(format!("cannot create {develop}: {start} has no commits")));
		}
		git(repo, &["branch", develop, start])?;
	}
	Ok(toast("Initialized git-flow"))
}

/// `git sparse-checkout set` with whitespace-separated paths (disables when
/// there are none).
fn sparse_set(repo: &Repo, paths: &str) -> Result<Outcome, GitError> {
	let mut args = vec!["sparse-checkout", "set"];
	args.extend(paths.split_whitespace());
	if args.len() == 2 {
		return simple(repo, &["sparse-checkout", "disable"], "Disabled sparse checkout");
	}
	simple(repo, &args, "Updated sparse checkout")
}

#[cfg(test)]
pub(crate) mod tests {
	use std::{
		path::{Path, PathBuf},
		sync::atomic::{AtomicUsize, Ordering},
	};

	use super::*;
	use crate::GitConfig;

	/// Distinguishes temp repositories created by one test process.
	static NEXT: AtomicUsize = AtomicUsize::new(0);

	/// A throwaway repository on `main` under the temp dir, removed on drop.
	pub struct TempRepo {
		/// The directory holding the worktree (and any bare remotes).
		pub dir:  PathBuf,
		/// The worktree.
		pub repo: Repo,
	}

	impl TempRepo {
		/// An empty repository with a test identity and signing off.
		pub fn new() -> Self {
			let dir = std::env::temp_dir().join(format!(
				"git-ops-{}-{}",
				std::process::id(),
				NEXT.fetch_add(1, Ordering::Relaxed)
			));
			let _ = std::fs::remove_dir_all(&dir);
			let work = dir.join("work tree");
			let root = init(&GitConfig::default(), &work, "main").unwrap();
			let repo = Repo { root, config: GitConfig::default() };
			let this = Self { dir, repo };
			configure(&this.repo.root);
			this
		}

		/// A repository with one commit of `a.txt`.
		pub fn with_commit() -> Self {
			let this = Self::new();
			this.write("a.txt", "one\n");
			this.commit("first");
			this
		}

		/// Runs git in the worktree, panicking on failure.
		pub fn git(&self, args: &[&str]) -> String {
			self
				.repo
				.git(args)
				.unwrap_or_else(|e| panic!("git {args:?}: {e}"))
		}

		/// Writes a worktree file (creating directories).
		pub fn write(&self, path: &str, content: &str) {
			let file = self.repo.abs(path);
			std::fs::create_dir_all(file.parent().unwrap()).unwrap();
			std::fs::write(file, content).unwrap();
		}

		/// Reads a worktree file.
		pub fn read(&self, path: &str) -> Option<String> {
			std::fs::read_to_string(self.repo.abs(path)).ok()
		}

		/// Stages everything and commits; returns the new id.
		pub fn commit(&self, message: &str) -> Oid {
			self.git(&["add", "-A"]);
			self.git(&["commit", "-q", "-m", message]);
			self.head()
		}

		/// The commit `spec` resolves to.
		pub fn rev(&self, spec: &str) -> Oid {
			self.git(&["rev-parse", spec]).trim().to_owned()
		}

		/// `HEAD`'s commit.
		pub fn head(&self) -> Oid {
			self.rev("HEAD")
		}

		/// The checked-out branch (`None` when detached).
		pub fn branch(&self) -> Option<String> {
			current_branch(&self.repo).unwrap()
		}

		/// Paths in `git diff --cached`.
		pub fn staged(&self) -> Vec<String> {
			self
				.git(&["diff", "--cached", "--name-only"])
				.lines()
				.map(str::to_owned)
				.collect()
		}

		/// Runs `op`, panicking on failure.
		pub fn exec(&self, op: Op) -> Outcome {
			execute(&self.repo, &op).unwrap_or_else(|e| panic!("{op:?}: {e}"))
		}

		/// A bare repository added as `origin`, with `main` pushed and
		/// tracked.
		pub fn with_origin(&self) -> PathBuf {
			let bare = self.dir.join("origin.git");
			let bare_arg = bare.to_string_lossy().into_owned();
			let mut command = base_command(&self.repo.config).unwrap();
			command.args(["init", "-q", "--bare", "-b", "main", &bare_arg]);
			run(command, "git", &[], None).unwrap();
			self.git(&["remote", "add", "origin", &bare_arg]);
			self.git(&["push", "-q", "-u", "origin", "main"]);
			bare
		}

		/// A second clone of `origin` (another developer).
		pub fn other_clone(&self, origin: &Path) -> Self {
			let dir = self
				.dir
				.join(format!("other-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
			let root = clone(&GitConfig::default(), &origin.to_string_lossy(), &dir).unwrap();
			configure(&root);
			// The clone lives inside `self.dir`; an empty `dir` keeps drop from
			// removing anything twice.
			Self { dir: PathBuf::new(), repo: Repo { root, config: GitConfig::default() } }
		}
	}

	impl Drop for TempRepo {
		fn drop(&mut self) {
			if !self.dir.as_os_str().is_empty() {
				let _ = std::fs::remove_dir_all(&self.dir);
			}
		}
	}

	/// Test identity and no signing or hooks, whatever the user's global
	/// config says.
	fn configure(root: &Path) {
		let repo = Repo { root: root.to_path_buf(), config: GitConfig::default() };
		for (key, value) in [
			("user.name", "Test"),
			("user.email", "test@example.com"),
			("commit.gpgsign", "false"),
			("tag.gpgsign", "false"),
			("core.hooksPath", "/dev/null"),
			("pull.rebase", "false"),
			("fetch.prune", "false"),
		] {
			repo.git(&["config", key, value]).unwrap();
		}
	}

	#[test]
	fn commit_amend_and_reword() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.write("b.txt", "b\n");
		t.exec(Op::Stage(vec![String::from("b.txt")]));
		let op = Op::Commit {
			summary: String::from("add b"),
			body:    String::from("why\n"),
			amend:   false,
			push:    false,
		};
		let outcome = t.exec(op);
		let second = t.head();
		assert_eq!(t.git(&["log", "-1", "--format=%B"]).trim_end(), "add b\n\nwhy");
		assert_eq!(
			outcome.record,
			Some(Record::Head {
				before: first.clone(),
				after:  second,
				mode:   ResetMode::Soft,
				label:  String::from("commit"),
			})
		);

		t.write("c.txt", "c\n");
		t.exec(Op::Stage(vec![String::from("c.txt")]));
		let op = Op::Commit {
			summary: String::from("add b and c"),
			body:    String::new(),
			amend:   true,
			push:    false,
		};
		let amended = t.exec(op);
		assert_eq!(t.rev("HEAD^"), first);
		assert!(t.git(&["ls-tree", "--name-only", "HEAD"]).contains("c.txt"));
		assert!(matches!(amended.record, Some(Record::Head { ref label, .. }) if label == "amend"));

		// Staged changes stay staged and out of the reworded commit.
		t.write("a.txt", "changed\n");
		t.exec(Op::Stage(vec![String::from("a.txt")]));
		let tree = t.rev(concat!("HEAD^", "{tree}"));
		t.exec(Op::Reword { summary: String::from("reworded"), body: String::from("body") });
		assert_eq!(t.git(&["log", "-1", "--format=%B"]).trim_end(), "reworded\n\nbody");
		assert_eq!(t.rev(concat!("HEAD^", "{tree}")), tree);
		assert_eq!(t.staged(), ["a.txt"]);
	}

	#[test]
	fn empty_summary_is_rejected() {
		let t = TempRepo::with_commit();
		let op = Op::Commit {
			summary: String::from("  "),
			body:    String::new(),
			amend:   false,
			push:    false,
		};
		assert!(matches!(execute(&t.repo, &op), Err(GitError::Invalid(_))));
	}

	#[test]
	fn first_commit_has_no_record() {
		let t = TempRepo::new();
		t.write("a.txt", "a\n");
		t.exec(Op::StageAll);
		let op = Op::Commit {
			summary: String::from("root"),
			body:    String::new(),
			amend:   false,
			push:    false,
		};
		assert_eq!(t.exec(op).record, None);
		assert_eq!(t.git(&["log", "--format=%s"]).trim(), "root");
	}

	#[test]
	fn commit_and_push() {
		let t = TempRepo::with_commit();
		let origin = t.with_origin();
		t.write("b.txt", "b\n");
		t.exec(Op::StageAll);
		let op = Op::Commit {
			summary: String::from("b"),
			body:    String::new(),
			amend:   false,
			push:    true,
		};
		let outcome = t.exec(op);
		assert!(outcome.message.ends_with("and pushed"), "{}", outcome.message);
		let bare = Repo { root: origin, config: GitConfig::default() };
		assert_eq!(bare.git(&["rev-parse", "main"]).unwrap().trim(), t.head());
	}

	#[test]
	fn stage_unstage_on_unborn_and_born_head() {
		let t = TempRepo::new();
		t.write("new file.txt", "x\n");
		t.exec(Op::Stage(vec![String::from("new file.txt")]));
		assert_eq!(t.staged(), ["new file.txt"]);
		t.exec(Op::Unstage(vec![String::from("new file.txt")]));
		assert!(t.staged().is_empty());
		t.exec(Op::StageAll);
		t.exec(Op::UnstageAll);
		assert!(t.staged().is_empty());

		let t = TempRepo::with_commit();
		std::fs::remove_file(t.repo.abs("a.txt")).unwrap();
		t.write("b*.txt", "literal\n");
		t.write("bb.txt", "other\n");
		t.exec(Op::Stage(vec![String::from("a.txt"), String::from("b*.txt")]));
		assert_eq!(t.staged(), ["a.txt", "b*.txt"]);
		t.exec(Op::Unstage(vec![String::from("a.txt")]));
		assert_eq!(t.staged(), ["b*.txt"]);
	}

	#[test]
	fn checkout_local_remote_and_detached() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.git(&["branch", "feature"]);
		let outcome = t.exec(Op::Checkout(String::from("feature")));
		assert_eq!(t.branch().as_deref(), Some("feature"));
		assert_eq!(
			outcome.record,
			Some(Record::Checkout {
				previous: String::from("main"),
				target:   String::from("feature"),
			})
		);

		t.with_origin();
		t.git(&["push", "-q", "origin", "feature:topic"]);
		t.git(&["fetch", "-q", "origin"]);
		t.exec(Op::Checkout(String::from("origin/topic")));
		assert_eq!(t.branch().as_deref(), Some("topic"));
		assert_eq!(t.git(&["rev-parse", "--abbrev-ref", "topic@{u}"]).trim(), "origin/topic");
		// Again: the existing local branch is reused.
		t.exec(Op::Checkout(String::from("main")));
		t.exec(Op::Checkout(String::from("origin/topic")));
		assert_eq!(t.branch().as_deref(), Some("topic"));

		t.write("a.txt", "two\n");
		t.commit("second");
		let outcome = t.exec(Op::CheckoutDetached(first.clone()));
		assert_eq!(t.branch(), None);
		assert_eq!(t.head(), first);
		assert_eq!(
			outcome.record,
			Some(Record::Checkout { previous: String::from("topic"), target: first })
		);

		let missing = execute(&t.repo, &Op::Checkout(String::from("nope")));
		assert!(matches!(missing, Err(GitError::Invalid(_))));
	}

	#[test]
	fn create_rename_delete_branch() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.write("a.txt", "two\n");
		t.commit("second");
		let outcome = t.exec(Op::CreateBranch { name: String::from("x"), at: Some(first.clone()) });
		assert_eq!(t.branch().as_deref(), Some("x"));
		assert_eq!(t.head(), first);
		assert_eq!(
			outcome.record,
			Some(Record::BranchCreate {
				branch:   String::from("x"),
				target:   first.clone(),
				previous: String::from("main"),
			})
		);
		let bad = execute(&t.repo, &Op::CreateBranch { name: String::from("a..b"), at: None });
		assert!(matches!(bad, Err(GitError::Invalid(_))));

		t.exec(Op::RenameBranch { from: String::from("x"), to: String::from("y") });
		assert_eq!(t.branch().as_deref(), Some("y"));
		let current = execute(&t.repo, &Op::DeleteBranches(vec![String::from("y")]));
		assert!(matches!(current, Err(GitError::Invalid(_))));
		t.exec(Op::Checkout(String::from("main")));
		let outcome = t.exec(Op::DeleteBranches(vec![String::from("y")]));
		assert!(!local_exists(&t.repo, "y").unwrap());
		assert_eq!(outcome.message, "Deleted y");
		assert_eq!(
			outcome.record,
			Some(Record::BranchDelete { branches: vec![(String::from("y"), first)] })
		);
	}

	#[test]
	fn delete_branches_all_or_none() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.write("a.txt", "two\n");
		let second = t.commit("second");
		t.git(&["branch", "feature/a", &first]);
		t.git(&["branch", "feature/ab"]);
		let wt = t.dir.join("linked");
		t.git(&["worktree", "add", "-q", "-b", "feature/wt", &wt.to_string_lossy()]);

		// A branch checked out in a linked worktree, or a missing one, refuses
		// the whole batch before git deletes the rest. `feature` is only a
		// folder: its `for-each-ref` pattern matches the branches under it.
		for refused in ["feature/wt", "feature"] {
			let names = vec![String::from("feature/ab"), String::from(refused)];
			let result = execute(&t.repo, &Op::DeleteBranches(names));
			assert!(matches!(result, Err(GitError::Invalid(_))), "{refused}: {result:?}");
			assert!(local_exists(&t.repo, "feature/ab").unwrap(), "{refused}");
		}

		let names = vec![String::from("feature/a"), String::from("feature/ab")];
		let outcome = t.exec(Op::DeleteBranches(names));
		assert_eq!(outcome.message, "Deleted 2 branches");
		assert_eq!(
			outcome.record,
			Some(Record::BranchDelete {
				branches: vec![
					(String::from("feature/a"), first),
					(String::from("feature/ab"), second),
				],
			})
		);
		assert!(!local_exists(&t.repo, "feature/a").unwrap());
		assert!(!local_exists(&t.repo, "feature/ab").unwrap());
	}

	#[test]
	fn fast_forward_merge_and_rebase() {
		let t = TempRepo::with_commit();
		let base = t.head();
		t.git(&["switch", "-q", "-c", "f"]);
		t.write("f.txt", "f\n");
		let f = t.commit("f");
		t.git(&["switch", "-q", "main"]);
		let outcome = t.exec(Op::FastForward(String::from("f")));
		assert_eq!(t.head(), f);
		assert!(matches!(outcome.record, Some(Record::Head { ref before, .. }) if *before == base));

		// In place: `g` is not checked out.
		t.git(&["branch", "g", &base]);
		assert_eq!(
			t.exec(Op::FastForwardTo { source: String::from("main"), target: String::from("g") })
				.record,
			None
		);
		assert_eq!(t.rev("g"), f);
		assert_eq!(t.branch().as_deref(), Some("main"));

		// A real merge of diverged branches.
		t.git(&["switch", "-q", "-c", "m"]);
		t.write("m.txt", "m\n");
		t.commit("m");
		t.git(&["switch", "-q", "main"]);
		t.write("main.txt", "main\n");
		let main = t.commit("main");
		let merged = t.exec(Op::Merge(String::from("m")));
		assert_eq!(t.rev("HEAD^1"), main);
		assert_eq!(t.rev("HEAD^2"), t.rev("m"));
		assert!(matches!(merged.record, Some(Record::Head { mode: ResetMode::Hard, .. })));

		// Rebase the current branch.
		t.git(&["switch", "-q", "-c", "r", &base]);
		t.write("r.txt", "r\n");
		t.commit("r");
		t.exec(Op::Rebase(String::from("main")));
		assert_eq!(t.rev("HEAD^"), t.rev("main"));

		// Rebase another branch onto main: leaves it checked out.
		t.git(&["switch", "-q", "-c", "s", &base]);
		t.write("s.txt", "s\n");
		t.commit("s");
		t.git(&["switch", "-q", "main"]);
		t.exec(Op::RebaseOnto { source: String::from("s"), target: String::from("main") });
		assert_eq!(t.branch().as_deref(), Some("s"));
		assert_eq!(t.rev("s^"), t.rev("main"));
	}

	#[test]
	fn cherry_pick_and_revert() {
		let t = TempRepo::with_commit();
		t.git(&["switch", "-q", "-c", "other"]);
		t.write("pick.txt", "pick\n");
		let pick = t.commit("pick");
		t.git(&["switch", "-q", "main"]);
		let outcome = t.exec(Op::CherryPick(pick));
		assert_eq!(t.read("pick.txt").as_deref(), Some("pick\n"));
		assert!(
			matches!(outcome.record, Some(Record::Head { ref label, .. }) if label == "cherry-pick")
		);

		t.write("a.txt", "changed\n");
		let change = t.commit("change");
		t.exec(Op::Revert(change));
		assert_eq!(t.read("a.txt").as_deref(), Some("one\n"));
		assert!(t.git(&["log", "-1", "--format=%s"]).starts_with("Revert"));
	}

	#[test]
	fn reset_modes() {
		let t = TempRepo::with_commit();
		let first = t.head();
		t.write("a.txt", "two\n");
		let second = t.commit("second");

		let soft = t.exec(Op::Reset { to: first.clone(), mode: ResetMode::Soft });
		assert_eq!(t.head(), first);
		assert_eq!(t.staged(), ["a.txt"]);
		assert!(
			matches!(soft.record, Some(Record::Head { mode: ResetMode::Soft, ref after, .. }) if *after == first)
		);

		t.git(&["reset", "-q", "--hard", &second]);
		t.exec(Op::Reset { to: first.clone(), mode: ResetMode::Mixed });
		assert!(t.staged().is_empty());
		assert_eq!(t.read("a.txt").as_deref(), Some("two\n"));

		t.git(&["reset", "-q", "--hard", &second]);
		t.exec(Op::Reset { to: first, mode: ResetMode::Hard });
		assert_eq!(t.read("a.txt").as_deref(), Some("one\n"));
		assert!(t.git(&["status", "--porcelain"]).is_empty());
	}

	#[test]
	fn tags_create_delete_push() {
		let t = TempRepo::with_commit();
		let origin = t.with_origin();
		let head = t.head();
		t.exec(Op::CreateTag {
			name:    String::from("light"),
			at:      head.clone(),
			message: None,
		});
		assert_eq!(t.git(&["cat-file", "-t", "refs/tags/light"]).trim(), "commit");
		let op = Op::CreateTag {
			name:    String::from("v1"),
			at:      head,
			message: Some(String::from("Release 1")),
		};
		t.exec(op);
		assert_eq!(t.git(&["cat-file", "-t", "refs/tags/v1"]).trim(), "tag");
		assert_eq!(
			t.git(&["tag", "-l", "--format=%(contents:subject)", "v1"])
				.trim(),
			"Release 1"
		);

		t.exec(Op::PushTag { remote: String::from("origin"), name: String::from("v1") });
		let bare = Repo { root: origin, config: GitConfig::default() };
		assert!(bare.git(&["tag", "-l"]).unwrap().contains("v1"));

		t.exec(Op::DeleteTag(String::from("light")));
		assert!(!t.git(&["tag", "-l"]).contains("light"));
	}

	#[test]
	fn stash_apply_pop_drop_and_file() {
		let t = TempRepo::with_commit();
		t.write("a.txt", "dirty\n");
		t.write("new.txt", "untracked\n");
		t.exec(Op::Stash(Some(String::from("wip"))));
		assert!(t.git(&["status", "--porcelain"]).is_empty());
		assert!(t.git(&["stash", "list"]).contains("wip"));

		t.exec(Op::StashApply(0));
		assert_eq!(t.read("new.txt").as_deref(), Some("untracked\n"));
		assert_eq!(t.git(&["stash", "list"]).lines().count(), 1);
		t.git(&["reset", "-q", "--hard"]);
		t.git(&["clean", "-qfd"]);

		t.exec(Op::StashPop(0));
		assert_eq!(t.read("a.txt").as_deref(), Some("dirty\n"));
		assert!(t.git(&["stash", "list"]).is_empty());

		t.exec(Op::Stash(None));
		t.exec(Op::StashDrop(0));
		assert!(t.git(&["stash", "list"]).is_empty());
		assert_eq!(t.exec(Op::Stash(None)).message, "No local changes to stash");

		t.write("u1.txt", "1\n");
		t.write("u2.txt", "2\n");
		t.exec(Op::StashFile(String::from("u1.txt")));
		assert_eq!(t.read("u1.txt"), None);
		assert_eq!(t.read("u2.txt").as_deref(), Some("2\n"));
	}

	#[test]
	fn fetch_prunes_deleted_remote_branches() {
		let t = TempRepo::with_commit();
		t.with_origin();
		t.git(&["push", "-q", "origin", "main:gone"]);
		t.git(&["fetch", "-q", "origin"]);
		assert!(exists(&t.repo, "refs/remotes/origin/gone").unwrap());
		t.exec(Op::DeleteRemoteBranch {
			remote: String::from("origin"),
			name:   String::from("gone"),
		});
		t.git(&["update-ref", "refs/remotes/origin/gone", "HEAD"]);
		t.exec(Op::Fetch { prune: false });
		assert!(exists(&t.repo, "refs/remotes/origin/gone").unwrap());
		t.exec(Op::Fetch { prune: true });
		assert!(!exists(&t.repo, "refs/remotes/origin/gone").unwrap());
	}

	#[test]
	fn pull_fast_forward_only_and_rebase() {
		let t = TempRepo::with_commit();
		let origin = t.with_origin();
		let other = t.other_clone(&origin);
		other.write("remote.txt", "r\n");
		let remote = other.commit("remote");
		other.git(&["push", "-q", "origin", "main"]);

		let before = t.head();
		let outcome = t.exec(Op::Pull(PullMode::FastForwardOnly));
		assert_eq!(t.head(), remote);
		assert_eq!(
			outcome.record,
			Some(Record::Head {
				before,
				after: remote,
				mode: ResetMode::Hard,
				label: String::from("pull")
			})
		);

		other.write("remote2.txt", "r\n");
		let remote2 = other.commit("remote 2");
		other.git(&["push", "-q", "origin", "main"]);
		t.write("local.txt", "l\n");
		t.commit("local");
		assert!(execute(&t.repo, &Op::Pull(PullMode::FastForwardOnly)).is_err());
		t.exec(Op::Pull(PullMode::Rebase));
		assert_eq!(t.rev("HEAD^"), remote2);
		assert_eq!(t.git(&["log", "-1", "--format=%s"]).trim(), "local");
	}

	#[test]
	fn push_sets_upstream_then_uses_it() {
		let t = TempRepo::with_commit();
		let origin = t.with_origin();
		t.git(&["switch", "-q", "-c", "feat"]);
		t.write("f.txt", "f\n");
		t.commit("f");
		t.exec(Op::Push { force: false });
		assert_eq!(t.git(&["rev-parse", "--abbrev-ref", "feat@{u}"]).trim(), "origin/feat");
		let bare = Repo { root: origin, config: GitConfig::default() };
		assert_eq!(bare.git(&["rev-parse", "feat"]).unwrap().trim(), t.head());

		t.write("f.txt", "g\n");
		t.commit("g");
		t.exec(Op::Push { force: false });
		assert_eq!(bare.git(&["rev-parse", "feat"]).unwrap().trim(), t.head());

		t.git(&["reset", "-q", "--hard", "HEAD^"]);
		t.write("f.txt", "h\n");
		t.commit("h");
		assert!(execute(&t.repo, &Op::Push { force: false }).is_err());
		t.git(&["fetch", "-q", "origin"]);
		t.exec(Op::Push { force: true });
		assert_eq!(bare.git(&["rev-parse", "feat"]).unwrap().trim(), t.head());
	}

	#[test]
	fn add_and_remove_remote() {
		let t = TempRepo::with_commit();
		let origin = t.with_origin();
		let op = Op::AddRemote {
			name:     String::from("up"),
			url:      origin.to_string_lossy().into_owned(),
			push_url: Some(String::from("/elsewhere.git")),
		};
		t.exec(op);
		assert_eq!(t.git(&["remote", "get-url", "--push", "up"]).trim(), "/elsewhere.git");
		assert!(exists(&t.repo, "refs/remotes/up/main").unwrap());
		t.exec(Op::RemoveRemote(String::from("up")));
		assert!(!t.git(&["remote"]).contains("up"));
	}

	#[test]
	fn save_patch_writes_mailbox() {
		let t = TempRepo::with_commit();
		let dest = t.dir.join("out.patch");
		t.exec(Op::SavePatch { id: t.head(), dest: dest.clone() });
		let patch = std::fs::read_to_string(dest).unwrap();
		assert!(patch.starts_with("From "));
		assert!(patch.contains("Subject: [PATCH] first"));
	}

	#[test]
	fn ignore_appends_once() {
		let t = TempRepo::with_commit();
		t.write(".gitignore", "target");
		t.exec(Op::Ignore(String::from("*.log")));
		t.exec(Op::Ignore(String::from(" *.log ")));
		assert_eq!(t.read(".gitignore").as_deref(), Some("target\n*.log\n"));

		let fresh = TempRepo::with_commit();
		fresh.exec(Op::Ignore(String::from("build/")));
		assert_eq!(fresh.read(".gitignore").as_deref(), Some("build/\n"));
	}

	#[test]
	fn discard_tracked_and_untracked() {
		let t = TempRepo::with_commit();
		t.write("a.txt", "changed\n");
		t.write("dir/new.txt", "new\n");
		t.write("keep.txt", "keep\n");
		t.exec(Op::Discard(vec![String::from("a.txt"), String::from("dir/new.txt")]));
		assert_eq!(t.read("a.txt").as_deref(), Some("one\n"));
		assert_eq!(t.read("dir/new.txt"), None);
		assert_eq!(t.read("keep.txt").as_deref(), Some("keep\n"));

		t.exec(Op::DeleteFile(String::from("keep.txt")));
		assert_eq!(t.read("keep.txt"), None);
	}

	#[test]
	fn abort_and_continue_conflicted_merge() {
		let t = TempRepo::with_commit();
		t.git(&["switch", "-q", "-c", "other"]);
		t.write("a.txt", "theirs\n");
		t.commit("theirs");
		t.git(&["switch", "-q", "main"]);
		t.write("a.txt", "ours\n");
		let ours = t.commit("ours");

		assert!(matches!(execute(&t.repo, &Op::Abort), Err(GitError::Invalid(_))));
		assert!(execute(&t.repo, &Op::Merge(String::from("other"))).is_err());
		assert_eq!(in_progress(&t.repo).unwrap(), Some(OperationKind::Merge));
		t.exec(Op::Abort);
		assert_eq!(in_progress(&t.repo).unwrap(), None);
		assert_eq!(t.head(), ours);
		assert!(t.git(&["status", "--porcelain"]).is_empty());

		assert!(execute(&t.repo, &Op::Merge(String::from("other"))).is_err());
		t.write("a.txt", "both\n");
		t.exec(Op::StageAll);
		t.exec(Op::Continue);
		assert_eq!(in_progress(&t.repo).unwrap(), None);
		assert_eq!(t.rev("HEAD^1"), ours);
		assert_eq!(t.rev("HEAD^2"), t.rev("other"));
	}

	#[test]
	fn gitflow_init_creates_develop() {
		let t = TempRepo::with_commit();
		t.exec(Op::GitflowInit(Gitflow::default()));
		assert_eq!(t.rev("develop"), t.rev("main"));
		assert_eq!(t.git(&["config", "gitflow.branch.develop"]).trim(), "develop");
		assert_eq!(t.git(&["config", "gitflow.prefix.feature"]).trim(), "feature/");
		assert_eq!(t.branch().as_deref(), Some("main"));
	}

	#[test]
	fn sparse_set_and_disable() {
		let t = TempRepo::new();
		t.write("keep/a.txt", "a\n");
		t.write("drop/b.txt", "b\n");
		t.commit("tree");
		t.exec(Op::SparseSet(String::from("keep\n")));
		assert!(t.read("keep/a.txt").is_some());
		assert_eq!(t.read("drop/b.txt"), None);
		t.exec(Op::SparseDisable);
		assert_eq!(t.read("drop/b.txt").as_deref(), Some("b\n"));
	}

	#[test]
	fn init_and_clone() {
		let t = TempRepo::with_commit();
		let origin = t.with_origin();
		let root = init(&GitConfig::default(), &t.dir.join("fresh"), "trunk").unwrap();
		let fresh = Repo { root, config: GitConfig::default() };
		assert_eq!(current_branch(&fresh).unwrap().as_deref(), Some("trunk"));

		let root =
			clone(&GitConfig::default(), &origin.to_string_lossy(), &t.dir.join("copy")).unwrap();
		let copy = Repo { root, config: GitConfig::default() };
		assert_eq!(rev(&copy, "HEAD").unwrap(), Some(t.head()));
		assert!(clone(&GitConfig::default(), " ", &t.dir.join("x")).is_err());
	}
}
