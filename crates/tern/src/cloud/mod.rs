//! Sends a tab to an E2B-compatible cloud machine and connects the window.
//!
//! [`tab`] gathers the tab (its checkouts, panes and splits); [`capture`]
//! bundles git objects; [`provider`] resolves credentials and templates;
//! [`job`] ends its omp panes, packs, starts, boots, connects, uploads and
//! applies the checkouts and conversations ([`manifest`]). [`apply`] runs on
//! the machine, [`machines`] persists adopted machines and the tabs they
//! hold, and [`keeper`] keeps connected machines alive. [`environment`]
//! defines shared environment data. [`back`] returns a recorded cloud tab,
//! downloading [`pack`]'s checkout bundles and conversations and reopening
//! its saved splits locally; diverged checkouts land in sibling worktrees.
//! [`discover`] has omp draft a project's environment on a fresh machine.

use std::{
	path::{Path, PathBuf},
	process::ExitCode,
};

pub mod apply;
pub mod back;
mod build;
pub mod capture;
pub mod discover;
mod env_store;
pub mod environment;
pub mod environments;
pub mod github;
pub mod job;
pub mod keeper;
pub mod machines;
pub mod manifest;
pub mod pack;
pub mod provider;
pub mod tab;

/// Where jobs land under the daemon user's home, followed by the sandbox id.
pub const JOB_DIR: &str = ".cache/tern/cloud";
/// The manifest's file name.
pub const MANIFEST: &str = "manifest.json";
/// The bundle's file name where [`capture`] writes it (each checkout's job
/// file is [`bundle_name`]).
pub const BUNDLE: &str = "cloud.bundle";
/// `omp auth export`'s file name in the job directory.
pub const SIGN_INS: &str = "sign-ins.json";
/// Where apply leaves [`manifest::Landed`], under the machine user's home.
pub const SENT: &str = ".config/tern/sent.json";
/// The GitHub token's file name.
pub const TOKEN: &str = "github-token";
/// The bundle's working-tree commit ref.
pub const REF: &str = "refs/tern/cloud";
/// Apply's exit status when a thin bundle needs full history.
pub const NEEDS_HISTORY: u8 = 3;
/// The machine image's Tern executable.
pub const MACHINE_TERN: &str = "/opt/tern/tern";
/// The daemon window holding the hidden apply pane.
pub const WORK_WINDOW: &str = "tern-cloud";

/// What login shell `shell` (empty: the user's) is typed to resume omp
/// session `file`: `omp --resume 'FILE'` quoted for it, POSIX-quoted for a
/// shell of no known flavor.
pub fn resume_line(shell: &str, file: &str) -> String {
	crate::daemon::typed_resume(shell, file)
		.unwrap_or_else(|| format!("omp --resume '{}'", file.replace('\'', r"'\''")))
}

/// The job-directory file name of checkout `index`'s bundle.
pub fn bundle_name(index: usize) -> String {
	format!("cloud-{index}.bundle")
}

/// The job-directory file name of conversation `index`'s archive.
pub fn archive_name(index: usize) -> String {
	format!("conversation-{index}.tar")
}

/// Dispatches `tern cloud apply DIR` on the machine.
pub fn main() -> ExitCode {
	let args: Vec<String> = std::env::args().skip(2).collect();
	match args.as_slice() {
		[command, dir] if command == "apply" => apply::run(Path::new(dir)),
		[command, dir] if command == "pack" => pack::run(Path::new(dir)),
		_ => {
			eprintln!("usage: tern cloud <apply|pack> DIR");
			ExitCode::from(2)
		},
	}
}

/// A safe project name, at most 64 ASCII characters, derived from the root
/// folder.
pub fn project_name(root: &Path) -> String {
	let name: String = root
		.file_name()
		.map_or_default(|n| n.to_string_lossy().into_owned())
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

/// Preserves a checkout's home-relative location, otherwise uses its project
/// name.
pub fn destination(root: &Path, home: Option<&Path>) -> String {
	if let Some(relative) = home.and_then(|home| root.strip_prefix(home).ok())
		&& !relative.as_os_str().is_empty()
	{
		return PathBuf::from("~")
			.join(relative)
			.to_string_lossy()
			.into_owned();
	}
	format!("~/{}", project_name(root))
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn project_names_are_safe_folder_names() {
		assert_eq!(project_name(Path::new("/w/my repo")), "my-repo");
		assert_eq!(project_name(Path::new("/w/stencil.so_v2")), "stencil.so_v2");
		assert_eq!(project_name(Path::new("/w/ünïcode")), "-n-code");
		assert_eq!(project_name(Path::new("/")), "project");
		assert_eq!(project_name(&Path::new("/w").join("x".repeat(80))).len(), 64);
	}
	#[test]
	fn destination_preserves_home_relative_location() {
		let home = Some(Path::new("/Users/can"));
		assert_eq!(destination(Path::new("/Users/can/work/pi"), home), "~/work/pi");
		assert_eq!(destination(Path::new("/opt/pi"), home), "~/pi");
		assert_eq!(destination(Path::new("/Users/candy/pi"), home), "~/pi");
		assert_eq!(destination(Path::new("/opt/pi"), None), "~/pi");
	}
}
