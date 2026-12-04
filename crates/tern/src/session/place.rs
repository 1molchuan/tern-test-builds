//! How the window names a pane's directory where it says where the pane is
//! (pane headers, the status line, the tab bar, a composer's place chip),
//! as omp's status line names its own:
//!
//! - in a linked git worktree: the project it belongs to (`stencil`), then the
//!   worktree's directory unless it is the branch's name
//!   (`stencil/fix-scroll`), then any subdirectory;
//! - under a scratch root (`/tmp`, `/var/tmp`, the system's temporary
//!   directory, `~/tmp`): the path below it, under a plain folder (a trash
//!   glyph in a status bar reads as a delete button; the tooltip's whole path
//!   says where it is);
//! - under a projects root (`~/Projects`, `~/repos`, `/work`): the path below
//!   it;
//! - anywhere else: the path with the home directory as `~`.
//!
//! A root itself keeps its whole path (`/tmp`, `/work`), and tooltips the
//! whole path ([`Place::path`]). Other locations (files, pickers, dialogs)
//! read as [`super::display_path`] has them.

use std::{
	path::{Path, PathBuf},
	sync::LazyLock,
};

use stencil_tern_icons::Icon;

use super::tilde;
use crate::gitinfo::{Checkout, Worktree};

/// A pane's directory as the window names it ([`super::Session::place`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Place {
	/// What the window shows: `stencil`, `scratch-1/logs`, `~/notes`, `/etc`.
	pub label: String,
	/// The whole path, `~`-abbreviated: the tooltip.
	pub path:  String,
	/// What kind of directory it is: a folder (scratch directories
	/// too) or a linked worktree ([`Icon::Tree`]).
	pub icon:  Icon,
}

/// One pane's formatted place and the inputs that determine it.
pub(super) struct Cached {
	dir:      PathBuf,
	home:     PathBuf,
	worktree: Option<(Worktree, Option<String>)>,
	place:    Place,
}

impl Cached {
	/// Reuses the pane's place until its directory, home or linked worktree
	/// changes.
	pub(super) fn get(
		cache: &mut Option<Self>,
		dir: &Path,
		home: &Path,
		git: Option<&Checkout>,
	) -> Place {
		let linked = git.and_then(|g| Some((g.worktree.as_ref()?, g.summary.branch.as_deref())));
		if let Some(cached) = cache.as_ref()
			&& cached.dir.as_os_str() == dir.as_os_str()
			&& cached.home.as_os_str() == home.as_os_str()
			&& cached
				.worktree
				.as_ref()
				.map(|(tree, branch)| (tree, branch.as_deref()))
				== linked
		{
			return cached.place.clone();
		}
		let place = Place::of(dir, home, git);
		*cache = Some(Self {
			dir:      dir.to_owned(),
			home:     home.to_owned(),
			worktree: linked.map(|(tree, branch)| (tree.clone(), branch.map(str::to_owned))),
			place:    place.clone(),
		});
		place
	}
}

/// The scratch roots other than `~/tmp`: the system's temporary directory
/// and the usual ones of the platform.
static SCRATCH: LazyLock<Vec<PathBuf>> = LazyLock::new(|| {
	let mut roots = Vec::new();
	// A browser tab has no filesystem; the daemon's machine has the rest.
	#[cfg(native)]
	roots.push(std::env::temp_dir());
	if cfg!(windows) {
		roots.extend(
			["TEMP", "TMP"]
				.into_iter()
				.filter_map(std::env::var_os)
				.map(PathBuf::from),
		);
		if let Some(root) = std::env::var_os("SystemRoot") {
			roots.push(Path::new(&root).join("Temp"));
		}
	} else {
		roots.extend(["/tmp", "/var/tmp"].map(PathBuf::from));
		if cfg!(target_os = "macos") {
			roots.extend(["/private/tmp", "/private/var/tmp"].map(PathBuf::from));
		}
	}
	roots.sort();
	roots.dedup();
	roots
});

/// The projects root outside the home directory.
const PROJECTS: &str = "/work";

/// The projects roots in the home directory.
const HOME_PROJECTS: [&str; 2] = ["Projects", "repos"];

impl Place {
	/// The place of `dir` for a user whose home is `home`; `git` is what its
	/// checkout shows, once read.
	pub fn of(dir: &Path, home: &Path, git: Option<&Checkout>) -> Self {
		let path = tilde(dir, home);
		if let Some(label) = git.and_then(|git| worktree(dir, git)) {
			return Self { label, path, icon: Icon::Tree };
		}
		let in_home = |root: &str| dir.strip_prefix(home).ok()?.strip_prefix(root).ok();
		// What lies in the home is placed by the home, also when the home
		// itself lies under a temporary directory (a headless session's).
		let scratch = if dir.starts_with(home) {
			in_home("tmp")
		} else {
			SCRATCH.iter().find_map(|root| dir.strip_prefix(root).ok())
		};
		if let Some(rest) = scratch {
			let label = below(rest).unwrap_or_else(|| path.clone());
			return Self { label, path, icon: Icon::Folder };
		}
		let label = dir
			.strip_prefix(PROJECTS)
			.ok()
			.or_else(|| HOME_PROJECTS.into_iter().find_map(in_home))
			.and_then(below)
			.unwrap_or_else(|| path.clone());
		Self { label, path, icon: Icon::Folder }
	}
}

/// Which block kind a file path opens as by default.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetKind {
	/// Chrome/V8 CPU profile (`.cpuprofile`) opened in a profiler block.
	Profile,
	/// `SQLite` database, data file, or `DB4S` project opened in a `SQLite`
	/// block.
	Sqlite,
	/// Jupyter notebook (`.ipynb`) opened in a notebook block.
	Notebook,
	/// Plain, source, or Markdown file opened in a file block.
	File,
}

/// Whether `path` names a Chrome/V8 CPU profile (`.cpuprofile`).
pub fn is_profile(path: &Path) -> bool {
	path
		.extension()
		.is_some_and(|ext| ext.eq_ignore_ascii_case("cpuprofile"))
}

/// Whether `path` names a Jupyter notebook (`.ipynb`).
pub fn is_notebook(path: &Path) -> bool {
	path
		.extension()
		.is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
}

/// Classifies `path` into the block kind it opens as (`Profile`, `Sqlite`,
/// `Notebook`, or `File`).
///
/// When `has_line` is true (a jump to a line number, e.g. `data.csv:42`), text
/// table files (CSV/TSV) open as text [`TargetKind::File`] instead of a
/// [`TargetKind::Sqlite`] table.
pub fn classify_target(
	path: &Path,
	has_line: bool,
	sqlite: &crate::settings::sqlite::SqliteSettings,
) -> TargetKind {
	if is_profile(path) {
		return TargetKind::Profile;
	}
	let line = has_line && crate::settings::sqlite::is_text_table(path);
	if !line && sqlite.opens(path) {
		return TargetKind::Sqlite;
	}
	if is_notebook(path) {
		return TargetKind::Notebook;
	}
	TargetKind::File
}

/// The path `rest` below a root, `None` for the root itself.
fn below(rest: &Path) -> Option<String> {
	(!rest.is_empty()).then(|| rest.display().to_string())
}

/// `dir`'s label in the linked worktree `git` names; `None` in a primary
/// checkout, or when `dir` isn't spelled under the worktree's root.
fn worktree(dir: &Path, git: &Checkout) -> Option<String> {
	let tree = git.worktree.as_ref()?;
	let rest = dir.strip_prefix(&tree.root).ok()?;
	let primary = tree.primary.file_name()?.to_string_lossy();
	let project = primary.strip_suffix(".git").unwrap_or(&primary);
	if project.is_empty() {
		return None;
	}
	let mut label = project.to_owned();
	let name = tree.root.file_name()?.to_string_lossy();
	if git.summary.branch.as_deref() != Some(&*name) {
		label.push('/');
		label.push_str(&name);
	}
	if let Some(rest) = below(rest) {
		label.push('/');
		label.push_str(&rest);
	}
	Some(label)
}

#[cfg(all(test, unix))]
mod tests {
	use super::*;
	use crate::gitinfo::{Summary, Worktree};

	const HOME: &str = "/Users/me";

	/// `dir`'s label and icon, outside any checkout.
	fn plain(dir: &str) -> (String, Icon) {
		let p = Place::of(Path::new(dir), Path::new(HOME), None);
		(p.label, p.icon)
	}

	/// `dir`'s label and icon in worktree `root` of `primary` on `branch`.
	fn linked(dir: &str, root: &str, primary: &str, branch: Option<&str>) -> (String, Icon) {
		let git = Checkout {
			summary:  Summary { branch: branch.map(str::to_owned), ..Summary::default() },
			worktree: Some(Worktree { root: root.into(), primary: primary.into() }),
		};
		let p = Place::of(Path::new(dir), Path::new(HOME), Some(&git));
		(p.label, p.icon)
	}

	#[test]
	fn projects_roots_drop_away_but_a_root_itself_reads_whole() {
		let folder = |s: &str| (s.to_owned(), Icon::Folder);
		assert_eq!(plain("/work/stencil"), folder("stencil"));
		assert_eq!(plain("/work/stencil/crates/ui"), folder("stencil/crates/ui"));
		assert_eq!(plain("/work"), folder("/work"));
		assert_eq!(plain("/workshop/x"), folder("/workshop/x"), "a sibling's prefix is no root");
		assert_eq!(plain("/Users/me/Projects/app"), folder("app"));
		assert_eq!(plain("/Users/me/Projects"), folder("~/Projects"));
		assert_eq!(plain("/Users/me/repos/app"), folder("app"));
		assert_eq!(plain("/Users/me/notes"), folder("~/notes"));
		assert_eq!(plain("/Users/me"), folder("~"));
		assert_eq!(plain("/etc"), folder("/etc"));
	}

	#[test]
	fn scratch_roots_drop_away_behind_a_plain_folder() {
		let trash = |s: &str| (s.to_owned(), Icon::Folder);
		assert_eq!(plain("/tmp/scratch-1"), trash("scratch-1"));
		assert_eq!(plain("/var/tmp/x/logs"), trash("x/logs"));
		assert_eq!(plain("/Users/me/tmp/try"), trash("try"));
		assert_eq!(plain("/tmp"), trash("/tmp"));
		let p = Place::of(Path::new("/Users/me/tmp/try"), Path::new(HOME), None);
		assert_eq!(p.path, "~/tmp/try", "the tooltip keeps the whole path");
	}

	#[test]
	fn a_linked_worktree_reads_as_its_project_naming_the_tree_only_off_its_branch() {
		let root = "/work/.tree/stencil/fix-scroll";
		let tree = |s: &str| (s.to_owned(), Icon::Tree);
		assert_eq!(linked(root, root, "/work/stencil", Some("fix-scroll")), tree("stencil"));
		assert_eq!(linked(root, root, "/work/stencil", Some("main")), tree("stencil/fix-scroll"));
		assert_eq!(linked(root, root, "/work/stencil", None), tree("stencil/fix-scroll"));
		assert_eq!(
			linked(&format!("{root}/crates/ui"), root, "/work/stencil", Some("fix-scroll")),
			tree("stencil/crates/ui")
		);
		assert_eq!(linked("/tmp/wt", "/tmp/wt", "/srv/repo.git", Some("wt")), tree("repo"));
		// Spelled through a link outside the root: the plain rules hold.
		assert_eq!(
			linked("/work/alias", root, "/work/stencil", Some("fix-scroll")),
			("alias".to_owned(), Icon::Folder)
		);
	}
}

#[cfg(test)]
mod target_tests {
	use super::*;
	use crate::settings::sqlite::SqliteSettings;

	#[test]
	fn profiles_and_notebooks_are_recognized_by_extension_case_insensitively() {
		assert_eq!(
			classify_target(Path::new("x.cpuprofile"), false, &SqliteSettings::default()),
			TargetKind::Profile
		);
		assert_eq!(
			classify_target(Path::new("x.CPUPROFILE"), false, &SqliteSettings::default()),
			TargetKind::Profile
		);
		assert_eq!(
			classify_target(Path::new("x.ipynb"), false, &SqliteSettings::default()),
			TargetKind::Notebook
		);
		assert_eq!(
			classify_target(Path::new("x.IPYNB"), false, &SqliteSettings::default()),
			TargetKind::Notebook
		);
		assert!(is_profile(Path::new("x.cpuprofile")));
		assert!(is_notebook(Path::new("x.ipynb")));
	}

	#[test]
	fn sqlite_files_open_as_sqlite() {
		assert_eq!(
			classify_target(Path::new("x.sqlite"), false, &SqliteSettings::default()),
			TargetKind::Sqlite
		);
		assert_eq!(
			classify_target(Path::new("x.db"), false, &SqliteSettings::default()),
			TargetKind::Sqlite
		);
		assert_eq!(
			classify_target(Path::new("x.sqbpro"), false, &SqliteSettings::default()),
			TargetKind::Sqlite
		);
	}

	#[test]
	fn csv_files_open_as_sqlite_but_as_file_with_a_line() {
		let dir = tempfile::tempdir().expect("temp dir");
		let path = dir.path().join("data.csv");
		std::fs::write(&path, "a,b\n1,2\n").expect("writes csv");
		assert_eq!(classify_target(&path, false, &SqliteSettings::default()), TargetKind::Sqlite);
		assert_eq!(classify_target(&path, true, &SqliteSettings::default()), TargetKind::File);
		let missing = dir.path().join("missing.csv");
		assert_eq!(classify_target(&missing, false, &SqliteSettings::default()), TargetKind::File);
	}

	#[test]
	fn plain_and_source_files_open_as_file() {
		assert_eq!(
			classify_target(Path::new("x.rs"), false, &SqliteSettings::default()),
			TargetKind::File
		);
		assert_eq!(
			classify_target(Path::new("x.md"), false, &SqliteSettings::default()),
			TargetKind::File
		);
	}
}
