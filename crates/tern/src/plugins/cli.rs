//! `tern plugin …`: the plugins directory's packages and catalog
//! ([`crate::daemon::cli`] parses and prints).
//!
//! The catalog comes from the session daemon, else from the directory; its
//! packages are installed from git or a local directory, removed, linked
//! and unlinked.
//!
//! An installed package is a copy at `<plugins>/<id>`; a linked one stays
//! where it is, named by `<plugins>/<id>.path`. Every change is staged in a
//! dot-named sibling (which the loader skips) and renamed into place.

use std::{
	fs, io,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	time::{SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use stencil_plugins::{
	catalog::{Catalog, Entry, Status},
	manifest::{self, Manifest},
};

use crate::{daemon::script::Script, settings::Settings};

/// What a mutating verb says when no daemon runs to reload.
pub const NO_DAEMON: &str = "no daemon running; changes apply at next start";

/// A package `install` or `link` put in place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Added {
	/// The plugin id.
	pub id:      String,
	/// Its version.
	pub version: String,
	/// Where it lives now: the copy, or the linked directory.
	pub dir:     PathBuf,
}

/// The plugins directory ([`super::dir`]).
///
/// # Errors
/// When this machine has no config directory.
pub fn plugins_dir() -> io::Result<PathBuf> {
	super::dir()
		.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no config directory for plugins"))
}

/// The catalog of the daemon serving window `window` as it said hello,
/// else the plugins directory's ([`local`]).
pub fn catalog(window: &str) -> Catalog {
	Script::connect(window)
		.ok()
		.and_then(|script| script.plugins().map(Catalog::from_json))
		.and_then(|parsed| {
			parsed
				.inspect_err(|error| tracing::warn!(%error, "cannot decode the daemon's plugins"))
				.ok()
		})
		.unwrap_or_else(local)
}

/// The plugins directory's catalog without running any plugin: every valid
/// package ready unless the settings turn it off.
pub fn local() -> Catalog {
	let Some(dir) = super::dir() else {
		return Catalog { canvas: true, ..Catalog::default() };
	};
	let installed = manifest::load(&dir);
	let switches = super::switches(&Settings::load());
	Catalog {
		plugins:  installed
			.packages
			.iter()
			.map(|package| {
				package.entry(if switches.allows(package.id()) {
					Status::Ready
				} else {
					Status::Disabled
				})
			})
			.collect(),
		problems: installed.problems,
		jit:      false,
		canvas:   true,
	}
}

/// Has the daemon serving window `window` reload plugin `plugin`, or all
/// its plugins when `plugin` is empty (its windows reload the same); its
/// new catalog.
///
/// # Errors
/// When no daemon runs, or it does not answer with a catalog.
pub fn reload(window: &str, plugin: &str) -> io::Result<Catalog> {
	let script = Script::connect(window)
		.map_err(|_| io::Error::new(io::ErrorKind::NotConnected, "no daemon running"))?;
	let json = script.reload_plugins(plugin)?;
	Catalog::from_json(&json).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Reloads the daemon serving window `window` after a change to the
/// plugins directory.
///
/// Returns what to tell the user: [`NO_DAEMON`], why the reload failed, the
/// plugins that fail and the directory's problems, or nothing.
pub fn apply(window: &str) -> String {
	let Ok(script) = Script::connect(window) else {
		return NO_DAEMON.to_owned();
	};
	match script.reload_plugins("").and_then(|json| {
		Catalog::from_json(&json).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
	}) {
		Ok(catalog) => trouble(&catalog),
		Err(error) => format!("the daemon did not reload its plugins: {error}"),
	}
}

/// Whether every plugin in `catalog` loaded and nothing else is wrong.
pub fn healthy(catalog: &Catalog) -> bool {
	catalog.problems.is_empty()
		&& catalog
			.plugins
			.iter()
			.all(|entry| !matches!(entry.status, Status::Failed(_)))
}

/// `catalog` as text: a line per plugin (`ID VERSION NAME — N blocks, M
/// lenses[, window]  STATUS`), then a line per problem.
pub fn text(catalog: &Catalog) -> String {
	if catalog.plugins.is_empty() && catalog.problems.is_empty() {
		return String::from("no plugins");
	}
	let lines: Vec<String> = catalog
		.plugins
		.iter()
		.map(line)
		.chain(
			catalog
				.problems
				.iter()
				.map(|p| format!("problem {}: {}", p.dir, p.error)),
		)
		.collect();
	lines.join("\n")
}

/// The lines of [`text`] about what failed: plugins that did not load and
/// the problems.
fn trouble(catalog: &Catalog) -> String {
	let lines: Vec<String> = catalog
		.plugins
		.iter()
		.filter(|entry| matches!(entry.status, Status::Failed(_)))
		.map(line)
		.chain(
			catalog
				.problems
				.iter()
				.map(|p| format!("problem {}: {}", p.dir, p.error)),
		)
		.collect();
	lines.join("\n")
}

/// One plugin's line of [`text`].
fn line(entry: &Entry) -> String {
	let status = match &entry.status {
		Status::Ready => "ready",
		Status::Disabled => "disabled",
		Status::Failed(why) => return format!("{}failed: {}", head(entry), first_line(why)),
	};
	if entry.paused.is_empty() {
		format!("{}{status}", head(entry))
	} else {
		format!("{}{status}, paused over budget: {}", head(entry), entry.paused.join(", "))
	}
}

/// A plugin line up to its status.
fn head(entry: &Entry) -> String {
	format!(
		"{} {} {} — {} blocks, {} lenses{}  ",
		entry.id,
		entry.version,
		entry.name,
		entry.blocks.len(),
		entry.lenses.len(),
		if entry.window { ", window" } else { "" },
	)
}

/// The first line of `text`.
fn first_line(text: &str) -> &str {
	text.lines().next().unwrap_or_default()
}

/// Installs the package at `source` as `<plugins>/<id>`.
///
/// A git source (an `https://`, `http://`, `git@` or `ssh://` URL, or
/// `github.com/OWNER/REPO[/PATH]`, whose package is the clone's directory
/// PATH) is cloned first, anything else is a local directory. `force`
/// replaces an installed copy of the same id.
///
/// # Errors
/// When `source` is not a valid package, git fails, PATH is not a directory
/// inside the clone, the id is already installed (always when linked), or
/// copying fails.
pub fn install(source: &str, force: bool) -> io::Result<Added> {
	let plugins = plugins_dir()?;
	let fetched = remote(source).map(|git| git.fetch()).transpose()?;
	let from = match &fetched {
		Some((_, dir)) => dir.clone(),
		None => local_dir(source)?,
	};
	let manifest = validate(&from)?;
	let id = manifest.id.clone();
	let dest = plugins.join(&id);
	let found = manifest::load(&plugins)
		.packages
		.into_iter()
		.find(|p| p.id() == id)
		.map(|p| p.dir);
	let linked = plugins.join(format!("{id}.path")).is_file()
		|| found
			.as_deref()
			.is_some_and(|dir| dir.parent() != Some(plugins.as_path()));
	let at = found.as_deref().unwrap_or(&dest).display();
	if linked {
		return Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			format!("{id} is linked ({at}); use unlink first"),
		));
	}
	if !force && (found.is_some() || fs::symlink_metadata(&dest).is_ok()) {
		return Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			format!("{id} is already installed ({at}); --force replaces it"),
		));
	}
	fs::create_dir_all(&plugins)?;
	let staging = Scratch(sibling(&plugins, &id, "new"));
	remove_any(&staging.0).or_else(absent)?;
	copy(&from, &staging.0)?;
	replace(&staging.0, &dest)?;
	if let Some(old) = found.filter(|dir| *dir != dest) {
		remove_any(&old)?;
	}
	Ok(Added { id, version: manifest.version, dir: dest })
}

/// Removes installed package `id` (a directory in the plugins directory).
///
/// # Errors
/// When `id` is linked (`unlink` removes those), not installed, or cannot
/// be removed.
pub fn remove(id: &str) -> io::Result<PathBuf> {
	let plugins = plugins_dir()?;
	named(id)?;
	let linked =
		|| io::Error::new(io::ErrorKind::InvalidInput, format!("{id} is linked; use unlink"));
	if plugins.join(format!("{id}.path")).is_file() {
		return Err(linked());
	}
	let found = manifest::load(&plugins)
		.packages
		.into_iter()
		.find(|p| p.id() == id)
		.map(|p| p.dir);
	let dir = match found {
		Some(dir) if dir.parent() == Some(plugins.as_path()) => dir,
		Some(_) => return Err(linked()),
		None => {
			let dir = plugins.join(id);
			if fs::symlink_metadata(&dir).is_err() {
				return Err(not_found(id, &plugins));
			}
			dir
		},
	};
	remove_any(&dir)?;
	Ok(dir)
}

/// Links the package in directory `dir` as `<plugins>/<id>.path`, which
/// names its absolute path.
///
/// # Errors
/// When `dir` is not a valid package, another package has its id, or the
/// link cannot be written.
pub fn link(dir: &str) -> io::Result<Added> {
	let plugins = plugins_dir()?;
	let target = local_dir(dir)?;
	let manifest = validate(&target)?;
	let id = manifest.id;
	let file = plugins.join(format!("{id}.path"));
	let other = manifest::load(&plugins)
		.packages
		.into_iter()
		.find(|p| p.id() == id && p.dir != target);
	if let Some(other) = other.filter(|_| !file.is_file()) {
		return Err(io::Error::new(
			io::ErrorKind::AlreadyExists,
			format!("{id} is already installed ({})", other.dir.display()),
		));
	}
	let text = target.to_str().ok_or_else(|| {
		io::Error::new(io::ErrorKind::InvalidInput, format!("{} is not UTF-8", target.display()))
	})?;
	fs::create_dir_all(&plugins)?;
	let staging = sibling(&plugins, &id, "link");
	fs::write(&staging, format!("{text}\n"))?;
	fs::rename(&staging, &file).inspect_err(|_| {
		let _ = fs::remove_file(&staging);
	})?;
	Ok(Added { id, version: manifest.version, dir: target })
}

/// Removes linked package `id`'s `.path` file (the package stays where it
/// is); the file removed.
///
/// # Errors
/// When `id` is installed rather than linked, not there at all, or the
/// file cannot be removed.
pub fn unlink(id: &str) -> io::Result<PathBuf> {
	let plugins = plugins_dir()?;
	named(id)?;
	let file = plugins.join(format!("{id}.path"));
	if file.is_file() {
		fs::remove_file(&file)?;
		return Ok(file);
	}
	let found = manifest::load(&plugins)
		.packages
		.into_iter()
		.find(|p| p.id() == id)
		.map(|p| p.dir);
	match found {
		Some(dir) if dir.parent() != Some(plugins.as_path()) => {
			let file = link_to(&plugins, &dir)?.ok_or_else(|| not_found(id, &plugins))?;
			fs::remove_file(&file)?;
			Ok(file)
		},
		Some(_) => Err(io::Error::new(
			io::ErrorKind::InvalidInput,
			format!("{id} is installed, not linked; use remove"),
		)),
		None => Err(not_found(id, &plugins)),
	}
}

/// Writes the `tern` module's Luau type definitions to `dir/tern.d.luau`
/// (for luau-lsp); the file written.
///
/// # Errors
/// When the file cannot be written.
pub fn types(dir: &str) -> io::Result<PathBuf> {
	let dir = std::env::current_dir()?.join(dir);
	fs::create_dir_all(&dir)?;
	let file = dir.join("tern.d.luau");
	fs::write(&file, stencil_plugins::TYPES)?;
	Ok(file)
}

/// The `.path` file in `plugins` that names `dir`.
fn link_to(plugins: &Path, dir: &Path) -> io::Result<Option<PathBuf>> {
	for entry in fs::read_dir(plugins)? {
		let path = entry?.path();
		if path.extension().is_some_and(|e| e == "path")
			&& fs::read_to_string(&path).is_ok_and(|text| Path::new(text.trim()) == dir)
		{
			return Ok(Some(path));
		}
	}
	Ok(None)
}

/// A git source of [`install`]: the repository and the package's directory
/// in it.
#[derive(Debug, PartialEq, Eq)]
struct Git {
	url: String,
	/// The package's directory in the clone; its root when `None`.
	dir: Option<String>,
}

impl Git {
	/// A shallow clone of the repository, and the package's directory in it.
	///
	/// # Errors
	/// When git fails, or `dir` is missing, a file or outside the clone.
	fn fetch(&self) -> io::Result<(Scratch, PathBuf)> {
		let scratch = clone(&self.url)?;
		let dir = match &self.dir {
			Some(dir) => inside(&scratch.0, dir, &self.url)?,
			None => scratch.0.clone(),
		};
		Ok((scratch, dir))
	}
}

/// The git source `source` names; `None` for a local path. A URL is cloned
/// as written; `github.com/OWNER/REPO/PATH` clones the repository and takes
/// the package from PATH.
fn remote(source: &str) -> Option<Git> {
	if ["https://", "http://", "git@", "ssh://"]
		.iter()
		.any(|scheme| source.starts_with(scheme))
	{
		return Some(Git { url: source.to_owned(), dir: None });
	}
	let path = source.strip_prefix("github.com/")?;
	let (repo, dir) = match path.match_indices('/').nth(1) {
		Some((at, _)) => (&path[..at], path[at + 1..].trim_matches('/')),
		None => (path, ""),
	};
	Some(Git {
		url: format!("https://github.com/{repo}"),
		dir: (!dir.is_empty()).then(|| dir.to_owned()),
	})
}

/// Directory `dir` of the clone at `root`, which may not lead out of it
/// (through `..` or a symbolic link); `url` names the clone in errors.
fn inside(root: &Path, dir: &str, url: &str) -> io::Result<PathBuf> {
	let found = dunce::canonicalize(root.join(dir))
		.map_err(|e| io::Error::new(e.kind(), format!("no directory {dir} in {url}")))?;
	if found.is_dir() && found.starts_with(dunce::canonicalize(root)?) {
		Ok(found)
	} else {
		Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{dir} is not a directory in {url}")))
	}
}

/// A shallow clone of `url` in a temporary directory.
fn clone(url: &str) -> io::Result<Scratch> {
	let scratch =
		Scratch(std::env::temp_dir().join(format!("tern-plugin-{}-{}", std::process::id(), nanos())));
	let mut git = Command::new("git");
	// Settings › Plugins installs from the windowed `tern.exe` too.
	let output = stencil_platform::console::windowless(&mut git)
		.args(["clone", "--depth", "1", "--quiet", "--"])
		.arg(url)
		.arg(&scratch.0)
		.env("GIT_TERMINAL_PROMPT", "0")
		.stdin(Stdio::null())
		.output()
		.map_err(|error| {
			if error.kind() == io::ErrorKind::NotFound {
				io::Error::new(io::ErrorKind::NotFound, "installing from git needs git")
			} else {
				error
			}
		})?;
	if !output.status.success() {
		let why = String::from_utf8_lossy(&output.stderr);
		return Err(io::Error::other(format!("git clone {url} failed: {}", why.trim())));
	}
	Ok(scratch)
}

/// Local directory `path` (`~` or `~/…` under the home directory, else
/// relative to the current directory), absolute.
fn local_dir(path: &str) -> io::Result<PathBuf> {
	let dir = match path.strip_prefix('~') {
		Some("") => crate::session::home_dir(),
		Some(rest) if rest.starts_with('/') => {
			crate::session::home_dir().join(rest.trim_start_matches('/'))
		},
		_ => std::env::current_dir()?.join(path),
	};
	let dir = dunce::canonicalize(&dir)
		.map_err(|e| io::Error::new(e.kind(), format!("no directory {path}: {e}")))?;
	if dir.is_dir() {
		Ok(dir)
	} else {
		Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{path} is not a directory")))
	}
}

/// The manifest of the package in `dir`, whose entries and styles exist.
fn validate(dir: &Path) -> io::Result<Manifest> {
	let invalid = |why: String| {
		io::Error::new(
			io::ErrorKind::InvalidData,
			format!("{} is not a plugin: {why}", dir.display()),
		)
	};
	manifest::package(dir).map(|p| p.manifest).map_err(invalid)
}

/// Fails for an id that could name something outside the plugins
/// directory.
fn named(id: &str) -> io::Result<()> {
	if id.is_empty() || id.starts_with('.') || id.contains(['/', '\\']) {
		return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("no plugin id {id}")));
	}
	Ok(())
}

/// No plugin `id` in `plugins`.
fn not_found(id: &str, plugins: &Path) -> io::Error {
	io::Error::new(io::ErrorKind::NotFound, format!("no plugin {id} in {}", plugins.display()))
}

/// Copies directory `from` to new directory `to`, following symbolic
/// links and leaving out `.git`.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
	fs::create_dir(to)?;
	for entry in fs::read_dir(from)? {
		let entry = entry?;
		if entry.file_name() == ".git" {
			continue;
		}
		let source = entry.path();
		let target = to.join(entry.file_name());
		if fs::metadata(&source)?.is_dir() {
			copy(&source, &target)?;
		} else {
			fs::copy(&source, &target)?;
		}
	}
	Ok(())
}

/// Puts directory `new` at `dest`, moving what was there aside first and
/// back if the move fails.
fn replace(new: &Path, dest: &Path) -> io::Result<()> {
	if fs::symlink_metadata(dest).is_err() {
		return fs::rename(new, dest);
	}
	let parent = dest.parent().unwrap_or(dest);
	let name = dest
		.file_name()
		.and_then(|n| n.to_str())
		.unwrap_or("plugin");
	let old = sibling(parent, name, "old");
	fs::rename(dest, &old)?;
	if let Err(error) = fs::rename(new, dest) {
		let _ = fs::rename(&old, dest);
		return Err(error);
	}
	remove_any(&old)
}

/// Removes `path`: a file or symbolic link itself, a directory with all
/// it holds.
fn remove_any(path: &Path) -> io::Result<()> {
	if fs::symlink_metadata(path)?.is_dir() {
		fs::remove_dir_all(path)
	} else {
		fs::remove_file(path)
	}
}

/// Accepts a failure that only says the path was not there.
fn absent(error: io::Error) -> io::Result<()> {
	if error.kind() == io::ErrorKind::NotFound {
		Ok(())
	} else {
		Err(error)
	}
}

/// A dot-named path beside `name` in `dir` for `what` (the loader skips
/// dot names), unique to this process.
fn sibling(dir: &Path, name: &str, what: &str) -> PathBuf {
	dir.join(format!(".{name}.{what}-{}-{}", std::process::id(), nanos()))
}

/// The clock's nanoseconds, to tell this process's scratch paths apart.
fn nanos() -> u128 {
	SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.map_or_default(|d| d.as_nanos())
}

/// A scratch directory, removed when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
	fn drop(&mut self) {
		let _ = fs::remove_dir_all(&self.0);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn git_sources_are_urls_and_github_paths() {
		let git = |url: &str, dir: Option<&str>| {
			Some(Git { url: url.to_owned(), dir: dir.map(str::to_owned) })
		};
		for url in ["https://example.com/p.git", "http://h/p", "git@github.com:o/p.git", "ssh://h/p"]
		{
			assert_eq!(remote(url), git(url, None));
		}
		assert_eq!(remote("github.com/o/p"), git("https://github.com/o/p", None));
		assert_eq!(remote("github.com/o/p/"), git("https://github.com/o/p", None));
		assert_eq!(
			remote("github.com/o/p/plugins/examples/x/"),
			git("https://github.com/o/p", Some("plugins/examples/x"))
		);
		assert_eq!(remote("plugins/github.com/o"), None);
		assert_eq!(remote("./hello"), None);
	}

	#[test]
	fn a_package_directory_stays_inside_its_clone() {
		let tmp = tempfile::tempdir().unwrap();
		let root = tmp.path().join("clone");
		fs::create_dir_all(root.join("plugins/x")).unwrap();
		fs::create_dir_all(tmp.path().join("outside")).unwrap();
		fs::write(root.join("file"), "").unwrap();
		assert_eq!(
			inside(&root, "plugins/x", "u").unwrap(),
			dunce::canonicalize(root.join("plugins/x")).unwrap()
		);
		for dir in ["missing", "file", "../outside"] {
			assert!(inside(&root, dir, "u").is_err(), "{dir}");
		}
		#[cfg(unix)]
		{
			std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("link")).unwrap();
			assert!(inside(&root, "link", "u").is_err());
		}
	}
}
