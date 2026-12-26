//! The files and folders `@` completes: `git ls-files` in a repository, else
//! a bounded walk of the working directory, cached briefly; and in a
//! repository, the files changed since the last commit.

use std::{
	collections::VecDeque,
	fs,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	time::{Duration, Instant},
};

/// How long a listing is reused.
const FRESH: Duration = Duration::from_secs(30);
/// How long the changed files are: an agent at work changes more of them.
const FRESH_CHANGES: Duration = Duration::from_secs(3);
/// The deepest directory the walk enters, below the working directory.
const MAX_DEPTH: usize = 6;
/// The most entries the walk lists.
const MAX_ENTRIES: usize = 5000;
/// Directories the walk skips (besides hidden ones).
const SKIP: [&str; 3] = [".git", "node_modules", "target"];

/// The working directory's files and folders, relative with `/` separators;
/// a folder ends with one.
#[derive(Debug, Default)]
pub struct Files {
	cwd:     PathBuf,
	at:      Option<Instant>,
	paths:   Vec<String>,
	/// The directory is in a git repository.
	git:     bool,
	changed: Option<(Instant, Vec<String>)>,
}

impl Files {
	/// The files under `cwd`: `git ls-files --cached --others
	/// --exclude-standard` when it is in a repository, else a walk (depth ≤ 6,
	/// ≤ 5000 entries, skipping `.git`, `node_modules`, `target` and hidden
	/// directories), and the folders holding them, first. Listed again after
	/// 30 s or for another `cwd`.
	pub fn list(&mut self, cwd: &Path) -> &[String] {
		let fresh = self.cwd == cwd && self.at.is_some_and(|at| at.elapsed() < FRESH);
		if !fresh {
			let listed = git(cwd, &["ls-files", "-z", "--cached", "--others", "--exclude-standard"]);
			self.git = listed.is_some();
			let files = listed.unwrap_or_else(|| walk(cwd));
			self.paths = folders(&files);
			self.paths.extend(files);
			cwd.clone_into(&mut self.cwd);
			self.at = Some(Instant::now());
			self.changed = None;
		}
		&self.paths
	}

	/// Whether the directory last listed is in a git repository.
	pub const fn in_git(&self) -> bool {
		self.git
	}

	/// The files under `cwd` that differ from the last commit, new ones
	/// included and deleted ones not.
	pub fn changed(&mut self, cwd: &Path) -> &[String] {
		self.list(cwd);
		if self
			.changed
			.as_ref()
			.is_none_or(|(at, _)| at.elapsed() >= FRESH_CHANGES)
		{
			let mut files =
				git(cwd, &["diff", "--name-only", "--relative", "--diff-filter=d", "-z", "HEAD"])
					// Before the first commit everything staged is new.
					.or_else(|| git(cwd, &["ls-files", "-z", "--cached"]))
					.unwrap_or_default();
			files.extend(
				git(cwd, &["ls-files", "-z", "--others", "--exclude-standard"]).unwrap_or_default(),
			);
			self.changed = Some((Instant::now(), files));
		}
		self.changed.as_ref().map_or(&[], |(_, files)| files)
	}
}

/// The folders holding `files`, each once and ending with `/`, sorted.
fn folders(files: &[String]) -> Vec<String> {
	let mut seen = std::collections::BTreeSet::new();
	for file in files {
		let mut path = file.as_str();
		while let Some(end) = path.rfind('/') {
			// A folder seen has its parents seen too.
			if !seen.insert(&file[..=end]) {
				break;
			}
			path = &path[..end];
		}
	}
	seen.into_iter().map(str::to_owned).collect()
}

/// The paths git command `args` prints in `cwd`, NUL separated; `None` when it
/// fails: outside a repository, or without git.
fn git(cwd: &Path, args: &[&str]) -> Option<Vec<String>> {
	let out = Command::new("git")
		.arg("-C")
		.arg(cwd)
		.args(args)
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	if !out.status.success() {
		return None;
	}
	let mut files: Vec<String> = out
		.stdout
		.split(|&b| b == 0)
		.filter(|name| !name.is_empty())
		.map(|name| String::from_utf8_lossy(name).into_owned())
		.collect();
	// An unmerged path is listed once per stage, and new files come apart.
	files.sort_unstable();
	files.dedup();
	Some(files)
}

/// The files under `root`, breadth first, sorted within each directory.
fn walk(root: &Path) -> Vec<String> {
	let mut files = Vec::new();
	let mut queue = VecDeque::from([(root.to_path_buf(), String::new(), 0)]);
	while let Some((dir, rel, depth)) = queue.pop_front() {
		let Ok(entries) = fs::read_dir(&dir) else {
			continue;
		};
		let mut entries: Vec<_> = entries.flatten().collect();
		entries.sort_by_key(fs::DirEntry::file_name);
		for entry in entries {
			let name = entry.file_name().to_string_lossy().into_owned();
			let path = format!("{rel}{name}");
			let Ok(kind) = entry.file_type() else {
				continue;
			};
			if kind.is_dir() {
				if depth < MAX_DEPTH && !name.starts_with('.') && !SKIP.contains(&name.as_str()) {
					queue.push_back((entry.path(), format!("{path}/"), depth + 1));
				}
			} else if kind.is_file() || entry.path().is_file() {
				files.push(path);
				if files.len() == MAX_ENTRIES {
					return files;
				}
			}
		}
	}
	files
}
