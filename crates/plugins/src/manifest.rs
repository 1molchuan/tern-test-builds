//! `plugin.toml` (schema 1) and the plugins directory: subdirectories
//! holding a manifest (symlinks followed) and `<name>.path` files naming a
//! linked package directory (`tern plugin link`).

use std::{
	collections::HashSet,
	fs,
	path::{Component, Path, PathBuf},
};

use serde::Deserialize;

use crate::catalog::{BlockType, Entry, LensRule, Problem, Status};

/// Largest `plugin.toml`.
const MANIFEST_MAX: u64 = 64 << 10;
/// Largest total of a plugin's `styles`.
const STYLES_MAX: usize = 256 << 10;
/// Most plugins one host loads.
const PLUGINS_MAX: usize = 64;
/// The icon of plugins (and blocks) naming none or an unknown one.
const DEFAULT_ICON: &str = "puzzle";

/// A parsed `plugin.toml`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
	/// Manifest schema (1).
	pub schema:      u32,
	/// Unique id, `^[a-z][a-z0-9-]{0,31}$`.
	pub id:          String,
	/// Display name, 1–64 characters.
	pub name:        String,
	/// Free-form version.
	pub version:     String,
	/// One-line description.
	#[serde(default)]
	pub description: String,
	/// Icon name (`stencil_surface::icons::named`).
	#[serde(default)]
	pub icon:        Option<String>,
	/// Host-context entry, relative to the package.
	#[serde(default)]
	pub host:        Option<String>,
	/// Window-context entry, relative to the package.
	#[serde(default)]
	pub window:      Option<String>,
	/// Global style sheets, relative to the package.
	#[serde(default)]
	pub styles:      Vec<String>,
	/// Block types (`tern.block.define` in the host entry).
	#[serde(default)]
	pub blocks:      Vec<BlockDecl>,
	/// Command lenses (`tern.lens.define` in the host entry).
	#[serde(default)]
	pub lenses:      Vec<LensDecl>,
}

/// A `[[blocks]]` table.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockDecl {
	/// Id within the plugin (kind `<plugin>.<id>`).
	pub id:      String,
	/// Title ("New <title> block").
	pub title:   String,
	/// Icon name; the plugin's when absent.
	#[serde(default)]
	pub icon:    Option<String>,
	/// File-name globs ("Open with <title>").
	#[serde(default)]
	pub files:   Vec<String>,
	/// Whether the palette offers "New <title> block".
	#[serde(default = "yes")]
	pub palette: bool,
}

/// A `[[lenses]]` table.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LensDecl {
	/// Id within the plugin (lens `<plugin>.<id>`).
	pub id:       String,
	/// Globs over `program args…`.
	#[serde(rename = "match")]
	pub patterns: Vec<String>,
}

const fn yes() -> bool {
	true
}

/// The `plugins` and `plugins_disabled` settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switches {
	/// Whether plugins run at all.
	pub enabled:  bool,
	/// Ids of plugins turned off.
	pub disabled: Vec<String>,
}

impl Default for Switches {
	fn default() -> Self {
		Self { enabled: true, disabled: Vec::new() }
	}
}

impl Switches {
	/// Whether plugin `id` may run.
	#[must_use]
	pub fn allows(&self, id: &str) -> bool {
		self.enabled && !self.disabled.iter().any(|d| d == id)
	}
}

/// Where a host keeps plugins and their data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Paths {
	/// `<config>/plugins`.
	pub plugins: PathBuf,
	/// `<state>/plugin-data`.
	pub data:    PathBuf,
}

/// A valid plugin found in the plugins directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
	/// The package directory (a `.path` link's target for linked packages).
	pub dir:      PathBuf,
	/// Its manifest.
	pub manifest: Manifest,
	/// Its `styles`, concatenated (≤ 256 KiB).
	pub css:      String,
}

/// What the plugins directory holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Installed {
	/// Valid packages, sorted by id (at most 64).
	pub packages: Vec<Package>,
	/// Entries that are not usable plugins, and why.
	pub problems: Vec<Problem>,
}

impl Package {
	/// The plugin id.
	#[must_use]
	pub fn id(&self) -> &str {
		&self.manifest.id
	}

	/// The plugin's data directory, `<data>/<id>`.
	#[must_use]
	pub fn data_dir(&self, paths: &Paths) -> PathBuf {
		paths.data.join(self.id())
	}

	/// The absolute path of entry `rel` (`host`/`window`).
	#[must_use]
	pub fn path(&self, rel: &str) -> PathBuf {
		self.dir.join(rel)
	}

	/// The plugin's catalog entry with `status`.
	#[must_use]
	pub fn entry(&self, status: Status) -> Entry {
		let m = &self.manifest;
		let icon = icon(m.icon.as_deref());
		Entry {
			id: m.id.clone(),
			name: m.name.clone(),
			version: m.version.clone(),
			description: m.description.clone(),
			css: self.css.clone(),
			blocks: m
				.blocks
				.iter()
				.map(|b| BlockType {
					id:      b.id.clone(),
					title:   b.title.clone(),
					icon:    b
						.icon
						.as_deref()
						.map_or_else(|| icon.clone(), |i| self::icon(Some(i))),
					files:   b.files.clone(),
					palette: b.palette,
				})
				.collect(),
			lenses: m
				.lenses
				.iter()
				.map(|l| LensRule { id: l.id.clone(), patterns: l.patterns.clone() })
				.collect(),
			host: m.host.is_some(),
			window: m.window.is_some(),
			status,
			icon,
			paused: Vec::new(),
		}
	}
}

/// The canonical name of icon `name`, or the default.
fn icon(name: Option<&str>) -> String {
	name
		.and_then(stencil_surface::icons::named)
		.map_or(DEFAULT_ICON, |icon| icon.name())
		.to_owned()
}

/// Whether `id` matches `^[a-z][a-z0-9-]{0,31}$`: a plugin's id, or a
/// widget's within its plugin.
pub fn valid_id(id: &str) -> bool {
	let mut bytes = id.bytes();
	bytes.next().is_some_and(|b| b.is_ascii_lowercase())
		&& id.len() <= 32
		&& bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Checks that `path` is relative and stays inside the package.
fn relative(what: &str, path: &str) -> Result<(), String> {
	let p = Path::new(path);
	if path.is_empty()
		|| !p
			.components()
			.all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
	{
		return Err(format!("{what} {path:?} must be a relative path inside the plugin"));
	}
	Ok(())
}

/// Checks a context entry: relative, inside the package, `.luau` or `.lua`.
fn entry_path(what: &str, path: &str) -> Result<(), String> {
	relative(what, path)?;
	match Path::new(path).extension().and_then(|e| e.to_str()) {
		Some("luau" | "lua") => Ok(()),
		_ => Err(format!("{what} {path:?} must be a .luau or .lua file")),
	}
}

/// A manifest from `plugin.toml` text, checked against every schema-1 rule
/// that doesn't need the package's files.
///
/// # Errors
/// The first rule `text` breaks.
pub fn parse(text: &str) -> Result<Manifest, String> {
	if text.len() as u64 > MANIFEST_MAX {
		return Err("plugin.toml is larger than 64 KiB".into());
	}
	let table: toml::Table = toml::from_str(text).map_err(|e| e.message().to_owned())?;
	match table.get("schema") {
		None => return Err("missing schema".into()),
		Some(toml::Value::Integer(1)) => {},
		Some(toml::Value::Integer(n)) => return Err(format!("unsupported schema {n}")),
		Some(_) => return Err("schema must be an integer".into()),
	}
	let m: Manifest = toml::from_str(text).map_err(|e| e.message().to_owned())?;
	if !valid_id(&m.id) {
		return Err(format!("invalid id {:?} (lowercase letters, digits and -, 1-32 long)", m.id));
	}
	if m.id == "tern" {
		return Err("plugin id \"tern\" is reserved for native blocks".into());
	}
	let name_len = m.name.chars().count();
	if !(1..=64).contains(&name_len) {
		return Err("name must be 1-64 characters".into());
	}
	if m.host.is_none() && m.window.is_none() {
		return Err("needs a host or window entry".into());
	}
	if let Some(host) = &m.host {
		entry_path("host", host)?;
	}
	if let Some(window) = &m.window {
		entry_path("window", window)?;
	}
	for style in &m.styles {
		relative("style", style)?;
	}
	if m.host.is_none() && !m.blocks.is_empty() {
		return Err("blocks need a host entry".into());
	}
	if m.host.is_none() && !m.lenses.is_empty() {
		return Err("lenses need a host entry".into());
	}
	let mut seen = HashSet::new();
	for block in &m.blocks {
		if !valid_id(&block.id) {
			return Err(format!("invalid block id {:?}", block.id));
		}
		if !seen.insert(&block.id) {
			return Err(format!("duplicate block id {:?}", block.id));
		}
	}
	let mut seen = HashSet::new();
	for lens in &m.lenses {
		if !valid_id(&lens.id) {
			return Err(format!("invalid lens id {:?}", lens.id));
		}
		if !seen.insert(&lens.id) {
			return Err(format!("duplicate lens id {:?}", lens.id));
		}
		if lens.patterns.is_empty() {
			return Err(format!("lens {:?} needs at least one match pattern", lens.id));
		}
	}
	Ok(m)
}

/// The packages in `plugins_dir`: subdirectories with a `plugin.toml`
/// (symlinks followed) and `<name>.path` files whose trimmed content is an
/// absolute package directory. A missing directory holds none.
#[must_use]
pub fn load(plugins_dir: &Path) -> Installed {
	let mut installed = Installed::default();
	let Ok(read) = fs::read_dir(plugins_dir) else {
		return installed;
	};
	let mut names: Vec<_> = read.filter_map(Result::ok).map(|e| e.path()).collect();
	names.sort();
	let mut packages: Vec<Package> = Vec::new();
	for path in names {
		let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
			continue;
		};
		if name.starts_with('.') {
			continue;
		}
		let dir = if path.extension().is_some_and(|e| e == "path") && path.is_file() {
			match link(&path) {
				Ok(dir) => dir,
				Err(error) => {
					installed.problems.push(problem(&path, error));
					continue;
				},
			}
		} else if path.is_dir() {
			path
		} else {
			continue;
		};
		match package(&dir) {
			Ok(package) if packages.iter().any(|p| p.id() == package.id()) => {
				installed
					.problems
					.push(problem(&dir, format!("duplicate id {}", package.id())));
			},
			Ok(package) => packages.push(package),
			Err(error) => installed.problems.push(problem(&dir, error)),
		}
	}
	packages.sort_by(|a, b| a.id().cmp(b.id()));
	for extra in packages.drain(PLUGINS_MAX.min(packages.len())..) {
		installed
			.problems
			.push(problem(&extra.dir, "too many plugins".into()));
	}
	installed.packages = packages;
	installed
}

/// A problem with `dir`.
fn problem(dir: &Path, error: String) -> Problem {
	Problem { dir: dir.display().to_string(), error }
}

/// The package directory a `.path` file names.
fn link(file: &Path) -> Result<PathBuf, String> {
	let text = fs::read_to_string(file).map_err(|e| format!("cannot read link: {e}"))?;
	let dir = PathBuf::from(text.trim());
	if !dir.is_absolute() {
		return Err(format!("link target {:?} is not an absolute path", text.trim()));
	}
	if !dir.is_dir() {
		return Err(format!("link target {} is not a directory", dir.display()));
	}
	Ok(dir)
}

/// The package in `dir`: its manifest, entries and styles, or the problem
/// that keeps it from loading.
///
/// # Errors
/// When `plugin.toml` is missing, too large or invalid, an entry is
/// missing, or a style cannot be read or the styles are too large.
pub fn package(dir: &Path) -> Result<Package, String> {
	let file = dir.join("plugin.toml");
	let meta = fs::metadata(&file).map_err(|_| "no plugin.toml".to_owned())?;
	if meta.len() > MANIFEST_MAX {
		return Err("plugin.toml is larger than 64 KiB".into());
	}
	let text = fs::read_to_string(&file).map_err(|e| format!("cannot read plugin.toml: {e}"))?;
	let manifest = parse(&text)?;
	for entry in [&manifest.host, &manifest.window].into_iter().flatten() {
		if !dir.join(entry).is_file() {
			return Err(format!("missing entry {entry}"));
		}
	}
	let mut css = String::new();
	for style in &manifest.styles {
		let text = fs::read_to_string(dir.join(style))
			.map_err(|e| format!("cannot read style {style}: {e}"))?;
		if css.len() + text.len() > STYLES_MAX {
			return Err("styles are larger than 256 KiB".into());
		}
		if !css.is_empty() && !css.ends_with('\n') {
			css.push('\n');
		}
		css.push_str(&text);
	}
	Ok(Package { dir: dir.to_path_buf(), manifest, css })
}

#[cfg(test)]
mod tests {
	use super::*;

	const FULL: &str = r#"
schema = 1
id = "k8s"
name = "Kubernetes"
version = "0.1.0"
description = "Pods and friends"
icon = "boxes"
host = "host.luau"
window = "window.luau"
styles = ["k8s.css"]

[[blocks]]
id = "pods"
title = "Pods"
files = ["*.yaml"]

[[blocks]]
id = "logs"
title = "Logs"
icon = "no-such-icon"
palette = false

[[lenses]]
id = "get"
match = ["kubectl get *", "k get *"]
"#;

	#[test]
	fn full_manifest() {
		let m = parse(FULL).expect("valid");
		assert_eq!(m.id, "k8s");
		assert_eq!(m.host.as_deref(), Some("host.luau"));
		assert_eq!(m.blocks.len(), 2);
		assert!(m.blocks[0].palette);
		assert!(!m.blocks[1].palette);
		assert_eq!(m.lenses[0].patterns, ["kubectl get *", "k get *"]);

		let package = Package { dir: "/p/k8s".into(), manifest: m, css: ".a{}".into() };
		let entry = package.entry(Status::Ready);
		assert_eq!(entry.blocks[1].icon, DEFAULT_ICON);
		assert_eq!(entry.blocks[0].icon, entry.icon);
		assert!(entry.host && entry.window);
		assert_eq!(entry.lenses[0].id, "get");
	}

	fn rejects(text: &str, needle: &str) {
		let error = parse(text).expect_err(text);
		assert!(error.contains(needle), "{error:?} lacks {needle:?}");
	}

	#[test]
	fn rejections() {
		let base = "schema = 1\nid = \"x\"\nname = \"X\"\nversion = \"1\"\nhost = \"h.luau\"\n";
		rejects(&base.replace("\"x\"", "\"X-bad\""), "invalid id");
		rejects(&base.replace("\"x\"", "\"1x\""), "invalid id");
		rejects(&base.replace("\"x\"", "\"tern\""), "reserved");
		rejects(&base.replace("\"x\"", &format!("\"{}\"", "a".repeat(33))), "invalid id");
		rejects(&base.replace("schema = 1", "schema = 2"), "unsupported schema 2");
		rejects(&base.replace("schema = 1\n", ""), "missing schema");
		rejects(&base.replace("h.luau", "../h.luau"), "relative path");
		rejects(&base.replace("h.luau", "/abs/h.luau"), "relative path");
		rejects(&base.replace("h.luau", "h.js"), ".luau or .lua");
		rejects(&base.replace("\"X\"", "\"\""), "name");
		rejects(&base.replace("host = \"h.luau\"\n", ""), "host or window");
		rejects(
			&base.replace(
				"host = \"h.luau\"",
				"window = \"w.luau\"\n[[blocks]]\nid = \"b\"\ntitle = \"B\"",
			),
			"blocks need a host",
		);
		rejects(
			&base.replace(
				"host = \"h.luau\"",
				"window = \"w.luau\"\n[[lenses]]\nid = \"l\"\nmatch = [\"a *\"]",
			),
			"lenses need a host",
		);
		rejects(&format!("{base}color = \"red\"\n"), "unknown field");
		rejects(
			&format!("{base}[[blocks]]\nid = \"b\"\ntitle = \"B\"\nshape = 1\n"),
			"unknown field",
		);
		rejects(
			&format!(
				"{base}[[blocks]]\nid = \"b\"\ntitle = \"B\"\n[[blocks]]\nid = \"b\"\ntitle = \"C\"\n"
			),
			"duplicate block id",
		);
		rejects(&format!("{base}[[lenses]]\nid = \"l\"\nmatch = []\n"), "at least one");
		rejects(&format!("{base}# {}\n", "x".repeat(65 << 10)), "64 KiB");
	}

	fn write_package(dir: &Path, id: &str, extra: &str) {
		fs::create_dir_all(dir).unwrap();
		fs::write(
			dir.join("plugin.toml"),
			format!(
				"schema = 1\nid = \"{id}\"\nname = \"{id}\"\nversion = \"1\"\nhost = \
				 \"host.luau\"\n{extra}"
			),
		)
		.unwrap();
		fs::write(dir.join("host.luau"), "").unwrap();
	}

	#[test]
	fn load_directory() {
		let tmp = tempfile::tempdir().unwrap();
		let plugins = tmp.path().join("plugins");
		assert_eq!(load(&plugins), Installed::default());

		write_package(&plugins.join("b-dir"), "beta", "styles = [\"a.css\", \"b.css\"]\n");
		fs::write(plugins.join("b-dir/a.css"), ".a{}").unwrap();
		fs::write(plugins.join("b-dir/b.css"), ".b{}\n").unwrap();
		write_package(&plugins.join("a-dir"), "zeta", "");
		write_package(&plugins.join("c-dir"), "zeta", "");
		write_package(&plugins.join("d-dir"), "nohost", "");
		fs::remove_file(plugins.join("d-dir/host.luau")).unwrap();
		fs::create_dir_all(plugins.join("e-empty")).unwrap();
		let linked = tmp.path().join("linked");
		write_package(&linked, "alpha", "");
		fs::write(plugins.join("alpha.path"), format!("{}\n", linked.display())).unwrap();
		fs::write(plugins.join("bad.path"), "relative/dir").unwrap();
		#[cfg(unix)]
		std::os::unix::fs::symlink(tmp.path().join("linked"), plugins.join("f-symlink")).unwrap();

		let installed = load(&plugins);
		let ids: Vec<&str> = installed.packages.iter().map(Package::id).collect();
		assert_eq!(ids, ["alpha", "beta", "zeta"]);
		assert_eq!(installed.packages[1].css, ".a{}\n.b{}\n");
		assert_eq!(installed.packages[2].dir, plugins.join("a-dir"));
		assert_eq!(installed.packages[0].dir, linked);
		let errors: Vec<(&str, &str)> = installed
			.problems
			.iter()
			.map(|p| (Path::new(&p.dir).file_name().unwrap().to_str().unwrap(), &*p.error))
			.collect();
		assert!(errors.contains(&("c-dir", "duplicate id zeta")), "{errors:?}");
		assert!(errors.contains(&("d-dir", "missing entry host.luau")), "{errors:?}");
		assert!(errors.contains(&("e-empty", "no plugin.toml")), "{errors:?}");
		assert!(
			errors
				.iter()
				.any(|(d, e)| *d == "bad.path" && e.contains("absolute")),
			"{errors:?}"
		);
		#[cfg(unix)]
		assert!(errors.contains(&("f-symlink", "duplicate id alpha")), "{errors:?}");
	}

	#[test]
	fn too_many() {
		let tmp = tempfile::tempdir().unwrap();
		for i in 0..PLUGINS_MAX + 2 {
			write_package(&tmp.path().join(format!("p{i:03}")), &format!("p{i:03}"), "");
		}
		let installed = load(tmp.path());
		assert_eq!(installed.packages.len(), PLUGINS_MAX);
		assert_eq!(installed.problems.len(), 2);
		assert!(
			installed
				.problems
				.iter()
				.all(|p| p.error == "too many plugins")
		);
	}
}
