//! Finding a program on a `PATH` value, the way a shell would.

use std::{
	ffi::OsStr,
	path::{Path, PathBuf},
};

/// Extensions Windows tries after the bare name.
#[cfg(windows)]
const EXTENSIONS: [&str; 4] = ["exe", "cmd", "bat", "com"];

/// The first executable named `name` in the directories of `path` (a `PATH`
/// value), in order; on Windows `name.exe`, `.cmd`, `.bat` and `.com` too.
///
/// Callers pass the `PATH` they will run under (the login shell's for the
/// window, the pane's for `tern acp`), not necessarily this process's.
pub fn find(name: &str, path: &OsStr) -> Option<PathBuf> {
	if name.is_empty() {
		return None;
	}
	std::env::split_paths(path)
		.filter(|dir| !dir.as_os_str().is_empty())
		.find_map(|dir| candidate(&dir, name))
}

/// `dir/name` (or, on Windows, one of its extensions) when it is executable.
fn candidate(dir: &Path, name: &str) -> Option<PathBuf> {
	let file = dir.join(name);
	if executable(&file) {
		return Some(file);
	}
	#[cfg(windows)]
	for ext in EXTENSIONS {
		let file = dir.join(format!("{name}.{ext}"));
		if executable(&file) {
			return Some(file);
		}
	}
	None
}

/// Whether `file` is a regular file this user may execute.
#[cfg(unix)]
fn executable(file: &Path) -> bool {
	use std::os::unix::fs::PermissionsExt;
	std::fs::metadata(file)
		.is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether `file` is a regular file (Windows decides by extension).
#[cfg(not(unix))]
fn executable(file: &Path) -> bool {
	file.is_file()
}

#[cfg(all(test, unix))]
mod tests {
	use std::{ffi::OsString, os::unix::fs::PermissionsExt};

	use super::*;

	#[test]
	fn the_first_executable_on_path_wins_and_plain_files_are_skipped() {
		let root = tempfile::tempdir().unwrap();
		let dirs = ["a", "b", "c"].map(|name| root.path().join(name));
		for dir in &dirs {
			std::fs::create_dir(dir).unwrap();
		}
		let write = |dir: &Path, mode: u32| {
			let file = dir.join("agent");
			std::fs::write(&file, "#!/bin/sh\n").unwrap();
			std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
		};
		// `a` holds a non-executable file of that name; `b` and `c` real ones.
		write(&dirs[0], 0o644);
		write(&dirs[1], 0o755);
		write(&dirs[2], 0o755);
		let path: OsString = std::env::join_paths(&dirs).unwrap();
		assert_eq!(find("agent", &path), Some(dirs[1].join("agent")));
		let reversed = std::env::join_paths(dirs.iter().rev()).unwrap();
		assert_eq!(find("agent", &reversed), Some(dirs[2].join("agent")));
		assert_eq!(find("missing", &path), None);
	}
}
