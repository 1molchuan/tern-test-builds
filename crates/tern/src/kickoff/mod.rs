//! Kick off to cloud: a checkout goes to a cloud.stencil.so machine and
//! the window connects to it.
//!
//! [`capture`] snapshots the checkout as git objects (the index and the
//! working tree as two synthetic commits, bundled with what the remote
//! lacks); [`cloud`] is the client of cloud.stencil.so's machine broker;
//! [`github`] finds the GitHub token to send; [`job`] runs one kick off on
//! a thread (pack, start, install, connect, upload, apply); [`apply`] is
//! `tern kickoff apply` on the machine, rebuilding the checkout under the
//! user's home; [`keeper`] heartbeats connected machines and lists them
//! while the window runs; [`manifest`] is what the two sides agree on.
//!
//! `tern kickoff apply DIR` ([`main`]) is the machine's side on the command
//! line.

use std::{path::Path, process::ExitCode, sync::LazyLock};

pub mod apply;
pub mod capture;
pub mod cloud;
pub mod github;
pub mod job;
pub mod keeper;
pub mod manifest;

/// Where a job's files land on the machine, under the daemon user's home:
/// `<JOB_DIR>/<machine id>/`.
pub const JOB_DIR: &str = ".cache/tern/kickoff";
/// The manifest's file name in a job directory.
pub const MANIFEST: &str = "manifest.json";
/// The bundle's file name in a job directory.
pub const BUNDLE: &str = "kickoff.bundle";
/// The GitHub token's file name in a job directory.
pub const TOKEN: &str = "github-token";
/// The ref the bundle carries: the working-tree commit.
pub const REF: &str = "refs/tern/kickoff";
/// `tern kickoff apply`'s exit status when the thin bundle cannot be
/// applied (the clone failed or its prerequisites are missing): the window
/// sends a full-history bundle instead.
pub const NEEDS_HISTORY: u8 = 3;
/// Where the bootstrap installs Tern on a machine.
pub const MACHINE_TERN: &str = "/usr/local/bin/tern";
/// The build target a machine runs.
pub const MACHINE_TARGET: &str = "linux-x86_64";
/// The daemon window name the job's hidden apply pane belongs to.
pub const WORK_WINDOW: &str = "tern-kickoff";

/// `tern kickoff apply DIR`: rebuilds the checkout the job directory `DIR`
/// (relative to the current directory) describes under the user's home
/// ([`apply::run`]).
pub fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(2).collect();
	match args.as_slice() {
		[command, dir] if command == "apply" => apply::run(Path::new(dir)),
		_ => {
			eprintln!("usage: tern kickoff apply DIR");
			ExitCode::from(2)
		},
	}
}

/// Whether Kick off to cloud is offered.
///
/// The `TERN_KICKOFF` environment variable, `1` to turn it on: the feature
/// ships disabled, and without it the command, its Settings › Hosts ›
/// Cloud page and the machine keeper stay out of the window.
pub fn enabled() -> bool {
	static ENABLED: LazyLock<bool> =
		LazyLock::new(|| wanted(std::env::var("TERN_KICKOFF").ok().as_deref()));
	*ENABLED
}

/// Whether `TERN_KICKOFF`'s value turns the feature on: only `1` does, so
/// an empty or `0` value (or none at all) leaves it off.
fn wanted(value: Option<&str>) -> bool {
	value.is_some_and(|v| v.trim() == "1")
}

/// The project's name on the machine (`~/<name>`, the session's name): the
/// checkout folder's name with every character outside `[A-Za-z0-9._-]`
/// replaced by `-`, at most 64 characters; `project` for an unnamed root.
pub fn project_name(root: &Path) -> String {
	let name: String = root
		.file_name()
		.map(|n| n.to_string_lossy().into_owned())
		.unwrap_or_default()
		.chars()
		.map(|c| {
			if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
				c
			} else {
				'-'
			}
		})
		.take(64)
		.collect();
	if name.is_empty() {
		String::from("project")
	} else {
		name
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn only_one_turns_the_feature_on() {
		assert!(!wanted(None));
		assert!(!wanted(Some("")));
		assert!(!wanted(Some("0")));
		assert!(!wanted(Some("true")));
		assert!(wanted(Some("1")));
		assert!(wanted(Some(" 1 ")));
	}

	#[test]
	fn project_names_are_safe_folder_names() {
		assert_eq!(project_name(Path::new("/w/my repo")), "my-repo");
		assert_eq!(project_name(Path::new("/w/stencil.so_v2")), "stencil.so_v2");
		assert_eq!(project_name(Path::new("/w/ünïcode")), "-n-code");
		assert_eq!(project_name(Path::new("/")), "project");
		assert_eq!(project_name(&Path::new("/w").join("x".repeat(80))).len(), 64);
	}
}
