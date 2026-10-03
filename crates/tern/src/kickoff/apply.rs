//! `tern kickoff apply`: rebuilds a captured checkout on the machine.
//!
//! Runs in a hidden pane of the machine's daemon on the job directory the
//! window uploaded (`<JOB_DIR>/<machine id>`: the manifest, the bundle and
//! perhaps a GitHub token). It signs `gh` in and makes it git's credential
//! helper, sets the git identity where none is set, sends GitHub's SSH
//! URLs over HTTPS (the machine has no GitHub key), clones the remote (or
//! starts an empty repository for a full bundle), fetches the bundle and
//! rebuilds HEAD, the index and the working tree under `~/<name>`. Every
//! step prints `tern kickoff: …`, which the window shows as progress; git
//! and gh print through the same pane. A thin bundle that can't be applied
//! here (the clone failed, or its prerequisites are missing) ends with
//! [`NEEDS_HISTORY`] and nothing left behind, and the window sends the
//! whole history instead.

use std::{
	fs::{self, File},
	io,
	path::{Path, PathBuf},
	process::{Command, ExitCode, Stdio},
};

use super::{
	BUNDLE, MANIFEST, NEEDS_HISTORY, REF, TOKEN,
	manifest::{GitUser, Manifest},
};

/// Why apply stopped before the checkout was ready.
enum Stop {
	/// The thin bundle can't be applied here: the window sends the whole
	/// history (exit [`NEEDS_HISTORY`]).
	NeedsHistory,
	/// Anything else, said why (exit 1).
	Failed(String),
}

impl From<String> for Stop {
	fn from(why: String) -> Self {
		Self::Failed(why)
	}
}

/// Applies the job directory `job` (relative to the current directory, the
/// daemon user's home) and returns the command's exit status.
pub fn run(job: &Path) -> ExitCode {
	let job = match std::path::absolute(job) {
		Ok(job) => job,
		Err(error) => {
			eprintln!("tern kickoff: cannot resolve {}: {error}", job.display());
			return ExitCode::FAILURE;
		},
	};
	match apply(&job) {
		Ok(name) => {
			println!("tern kickoff: ready in ~/{name}");
			ExitCode::SUCCESS
		},
		Err(Stop::NeedsHistory) => ExitCode::from(NEEDS_HISTORY),
		Err(Stop::Failed(why)) => {
			eprintln!("tern kickoff: {why}");
			ExitCode::FAILURE
		},
	}
}

/// The steps, ending with the project's name.
fn apply(job: &Path) -> Result<String, Stop> {
	step("reading the manifest");
	let path = job.join(MANIFEST);
	let manifest: Manifest = fs::read(&path)
		.map_err(|e| e.to_string())
		.and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
		.map_err(|why| format!("cannot read {}: {why}", path.display()))?;
	let dest = crate::session::home_dir().join(&manifest.name);
	if dest.exists() {
		return Err(Stop::Failed(format!(
			"{} exists already; move it aside and kick off again",
			dest.display()
		)));
	}
	if manifest.github {
		github(job);
	}
	configure(manifest.user.as_ref())?;
	let bundle = job.join(BUNDLE);
	match (manifest.full, &manifest.remote) {
		(false, Some(remote)) => {
			step(&format!("cloning {}", remote.url));
			let mut clone = git(None, &[
				"clone",
				"--progress",
				"--no-checkout",
				"--origin",
				&remote.name,
				&remote.url,
			]);
			clone.env("GIT_TERMINAL_PROMPT", "0").arg(&dest);
			let mut verify = git(Some(&dest), &["bundle", "verify"]);
			verify.arg(&bundle);
			if execute(clone).and_then(|()| execute(verify)).is_err() {
				let _ = fs::remove_dir_all(&dest);
				return Err(Stop::NeedsHistory);
			}
		},
		(_, remote) => {
			step("starting a repository");
			let mut init = git(None, &["init", "--quiet"]);
			init.arg(&dest);
			execute(init)?;
			if let Some(remote) = remote {
				execute(git(Some(&dest), &["remote", "add", &remote.name, &remote.url]))?;
			}
		},
	}
	step("unpacking the bundle");
	let mut fetch = git(Some(&dest), &["fetch", "--quiet"]);
	fetch.arg(&bundle).arg(format!("{REF}:{REF}"));
	execute(fetch)?;
	step("rebuilding the checkout");
	let in_dest = |args: &[&str]| execute(git(Some(&dest), args));
	match (&manifest.branch, &manifest.head) {
		(Some(branch), Some(head)) => {
			in_dest(&["update-ref", &format!("refs/heads/{branch}"), head])?;
			in_dest(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])?;
		},
		(Some(branch), None) => {
			in_dest(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])?;
		},
		(None, Some(head)) => {
			in_dest(&["update-ref", "--no-deref", "HEAD", head])?;
		},
		(None, None) => {},
	}
	if let (Some(branch), Some(remote), Some(merge)) =
		(&manifest.branch, &manifest.remote, &manifest.merge)
	{
		in_dest(&["config", &format!("branch.{branch}.remote"), &remote.name])?;
		in_dest(&["config", &format!("branch.{branch}.merge"), merge])?;
	}
	in_dest(&["read-tree", "--reset", "-u", &manifest.worktree])?;
	in_dest(&["read-tree", &manifest.index])?;
	in_dest(&["update-ref", "-d", REF])?;
	if dest.join(".gitmodules").exists() {
		step("updating submodules");
		// The pane answers no prompt: a private submodule without
		// credentials fails rather than waits.
		let mut submodules = git(Some(&dest), &["submodule", "update", "--init", "--recursive"]);
		submodules.env("GIT_TERMINAL_PROMPT", "0");
		if let Err(why) = execute(submodules) {
			warn(&format!("submodules not updated: {why}"));
		}
	}
	if let Err(error) = fs::remove_dir_all(job) {
		warn(&format!("cannot remove {}: {error}", job.display()));
	}
	Ok(manifest.name)
}

/// Signs `gh` in with the job's token and makes it git's credential helper
/// for `github.com`; the token file goes whatever happened. A failure is
/// a warning: the checkout still comes, private remotes just need a sign-in.
fn github(job: &Path) {
	step("signing in to GitHub");
	let token = job.join(TOKEN);
	let signed_in = File::open(&token)
		.map_err(|e| format!("cannot read {}: {e}", token.display()))
		.and_then(|file| {
			let mut login = Command::new("gh");
			login
				.args(["auth", "login", "--hostname", "github.com", "--with-token"])
				.stdin(Stdio::from(file));
			execute(login)
		})
		.and_then(|()| {
			let mut setup = Command::new("gh");
			setup.args(["auth", "setup-git", "--hostname", "github.com"]);
			execute(setup)
		});
	if let Err(why) = signed_in {
		warn(&format!("GitHub sign-in failed: {why}"));
	}
	if let Err(error) = fs::remove_file(&token)
		&& error.kind() != io::ErrorKind::NotFound
	{
		warn(&format!("cannot remove {}: {error}", token.display()));
	}
}

/// Sets the git identity globally where none is set, and sends GitHub's
/// SSH URLs over HTTPS.
fn configure(user: Option<&GitUser>) -> Result<(), String> {
	step("configuring git");
	if let Some(user) = user {
		for (key, value) in [("user.name", &user.name), ("user.email", &user.email)] {
			let set = git(None, &["config", "--global", "--get", key])
				.stdout(Stdio::null())
				.status()
				.is_ok_and(|status| status.success());
			if !set {
				execute(git(None, &["config", "--global", key, value]))?;
			}
		}
	}
	execute(git(None, &[
		"config",
		"--global",
		"url.https://github.com/.insteadOf",
		"git@github.com:",
	]))?;
	execute(git(None, &[
		"config",
		"--global",
		"--add",
		"url.https://github.com/.insteadOf",
		"ssh://git@github.com/",
	]))
}

/// `git [-C dir] <args>`, printing through the pane.
fn git(dir: Option<&Path>, args: &[&str]) -> Command {
	let mut command = Command::new("git");
	if let Some(dir) = dir {
		command.arg("-C").arg(dir);
	}
	command.args(args);
	command
}

/// Runs `command` to completion with the pane's standard streams; a
/// failure names the call (the program said why itself).
fn execute(mut command: Command) -> Result<(), String> {
	let what = describe(&command);
	match command.status() {
		Ok(status) if status.success() => Ok(()),
		Ok(status) => Err(format!("{what} failed ({status})")),
		Err(error) => Err(format!("cannot run {what}: {error}")),
	}
}

/// `command` for people: its program and subcommand (`git clone`).
fn describe(command: &Command) -> String {
	let program = PathBuf::from(command.get_program());
	let program = program
		.file_name()
		.map_or_else(String::new, |p| p.to_string_lossy().into_owned());
	let mut args = command.get_args().map(|a| a.to_string_lossy());
	let mut subcommand = args.next();
	if subcommand.as_deref() == Some("-C") {
		args.next();
		subcommand = args.next();
	}
	match subcommand {
		Some(subcommand) => format!("{program} {subcommand}"),
		None => program,
	}
}

/// Prints a step for the pane (and the window's progress).
fn step(what: &str) {
	println!("tern kickoff: {what}");
}

/// Prints a warning for the pane: something the checkout does without.
fn warn(what: &str) {
	eprintln!("tern kickoff: warning: {what}");
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn calls_are_named_by_program_and_subcommand() {
		assert_eq!(
			describe(&git(Some(Path::new("/w/repo")), &["read-tree", "--reset"])),
			"git read-tree"
		);
		assert_eq!(describe(&git(None, &["config", "--global", "x"])), "git config");
		let mut gh = Command::new("/usr/local/bin/gh");
		gh.args(["auth", "login"]);
		assert_eq!(describe(&gh), "gh auth");
		assert_eq!(describe(&Command::new("git")), "git");
	}
}
