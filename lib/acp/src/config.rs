//! The built-in agents' own configuration: which files hold it on this
//! machine, and reading or changing one setting in them.
//!
//! An agent merges several files ([`files`]), the more specific over the
//! others. [`set`] changes a single key and leaves everything else as the
//! user wrote it: comments, order, spacing, settings nobody here knows. A
//! file that doesn't parse is never written.

use std::{
	ffi::OsStr,
	fs, io,
	ops::Range,
	path::{Path, PathBuf},
	process::Command,
	time::{Duration, Instant},
};

use jsonc_parser::{
	ParseOptions,
	cst::{CstInputValue, CstNode, CstObject, CstObjectProp, CstRootNode},
};
use serde_json::Value;
use stencil_os::{bounded::Bounded, user::Env};
use toml_edit::{DocumentMut, Item, Table, TableLike};

use crate::registry;

/// The last part of a key that stands for a new table at the end of a TOML
/// list of tables.
pub(crate) const APPEND: &str = "+";

/// Whom a configuration file speaks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
	/// Every project of the user.
	User,
	/// The file `OPENCODE_CONFIG` names.
	Custom,
	/// Everyone who works in the project.
	Project,
	/// The user in this project.
	Local,
}

impl Scope {
	/// Its id.
	pub const fn id(self) -> &'static str {
		match self {
			Self::User => "user",
			Self::Custom => "custom",
			Self::Project => "project",
			Self::Local => "local",
		}
	}
}

/// One of an agent's configuration files, there or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
	/// Whom it speaks for.
	pub scope: Scope,
	/// Where it is.
	pub path:  PathBuf,
	/// The files of the same scope the agent reads before this one, which wins
	/// (an `opencode.json` beside an `opencode.jsonc`), the last winning over
	/// the others.
	pub under: Vec<PathBuf>,
}

/// Why a configuration file couldn't be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
	/// It is no valid JSON or TOML.
	#[error("{}", stencil_i18n::tr!("config.malformed", path = path.display().to_string(), error = error.as_str()))]
	Malformed {
		/// The file.
		path:  PathBuf,
		/// What the parser says.
		error: String,
	},
	/// A setting above the one asked for holds something other than settings.
	#[error("{}", stencil_i18n::tr!("config.no_section", path = path.display().to_string(), key = key.as_str()))]
	NoSection {
		/// The file.
		path: PathBuf,
		/// The setting asked for.
		key:  String,
	},
	/// The setting that takes a list holds something else.
	#[error("{}", stencil_i18n::tr!("config.no_list", path = path.display().to_string(), key = key.as_str()))]
	NoList {
		/// The file.
		path: PathBuf,
		/// The setting asked for.
		key:  String,
	},
	/// A file operation failed.
	#[error("{0}")]
	Io(#[from] io::Error),
}

impl ConfigError {
	/// The file it is about, where it says so.
	pub fn path(&self) -> Option<&Path> {
		match self {
			Self::Malformed { path, .. }
			| Self::NoSection { path, .. }
			| Self::NoList { path, .. } => Some(path),
			Self::Io(_) => None,
		}
	}
}

/// The folders a project's files can be in, from `cwd` up to the checkout's
/// root.
fn project_dirs<'p>(cwd: &'p Path, home: Option<&'p Path>) -> Vec<&'p Path> {
	let mut dirs = Vec::new();
	for dir in cwd.ancestors() {
		if Some(dir) == home {
			break;
		}
		dirs.push(dir);
		if dir.join(".git").exists() {
			return dirs;
		}
	}
	// No checkout: the folders above say nothing of a project.
	dirs
}

/// The root of the checkout `cwd` is in; for a worktree, that of the main one.
fn checkout(cwd: &Path) -> Option<PathBuf> {
	let root = cwd.ancestors().find(|dir| dir.join(".git").exists())?;
	let main = fs::read_to_string(root.join(".git")).ok().and_then(|text| {
		let of = root.join(text.strip_prefix("gitdir:")?.trim());
		// `<main>/.git/worktrees/<name>`; a submodule's is in `modules`.
		let worktrees = of.parent().filter(|dir| dir.ends_with("worktrees"))?;
		let git = worktrees.parent().filter(|git| git.ends_with(".git"))?;
		Some(git.parent()?.to_owned())
	});
	Some(main.unwrap_or_else(|| root.to_owned()))
}

/// A project can have its own settings below the checkout root. Prefer
/// the nearest existing file, otherwise offer a new one at the root.
pub(crate) fn project(cwd: &Path, home: Option<&Path>, names: &[&str]) -> PathBuf {
	let dirs = project_dirs(cwd, home);
	let found = dirs
		.iter()
		.flat_map(|dir| names.iter().map(|name| dir.join(name)))
		.find(|path| path.is_file());
	let root = dirs.last().filter(|dir| dir.join(".git").exists());
	found.unwrap_or_else(|| root.map_or(cwd, |root| root).join(names[0]))
}

/// The files Codex reads for a project, the nearest to `cwd`, which wins, last:
/// those of the checkout, or without one the folder's own alone. Without any,
/// the one to make.
fn codex_project(cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
	let name = ".codex/config.toml";
	let mut dirs = project_dirs(cwd, home);
	if !cwd.ancestors().any(|dir| dir.join(".git").exists()) {
		dirs.truncate(1);
	}
	let mut files: Vec<PathBuf> = dirs.iter().rev().map(|dir| dir.join(name)).collect();
	files.retain(|path| path.is_file());
	if files.is_empty() {
		let root = dirs.last().filter(|dir| dir.join(".git").exists());
		files.push(root.map_or(cwd, |root| root).join(name));
	}
	files
}

/// The files `OpenCode` reads for a project, the winning one last: those
/// directly in its folders, then those in an `.opencode` of theirs, in each
/// the nearest to `cwd` and the one with comments last. Without any, the one
/// to make.
fn opencode_project(cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
	let dirs = project_dirs(cwd, home);
	let nearest = |name: &str| {
		dirs
			.iter()
			.map(|dir| dir.join(name))
			.find(|path| path.is_file())
	};
	let names =
		["opencode.json", "opencode.jsonc", ".opencode/opencode.json", ".opencode/opencode.jsonc"];
	let mut files: Vec<PathBuf> = names.into_iter().filter_map(nearest).collect();
	if files.is_empty() {
		files.push(project(cwd, home, &names[..1]));
	}
	files
}

/// The configuration files of built-in agent `agent` for a session in `cwd`,
/// each scope once, the user's first among those every agent has.
pub fn files(agent: &str, cwd: &Path, env: Env<'_>) -> Vec<File> {
	let home = env.home();
	let project_file = |names: &[&str]| project(cwd, home.as_deref(), names);
	let mut files = Vec::<File>::new();
	let mut add = |scope, path: PathBuf| {
		if path.is_absolute() && !files.iter().any(|file| file.path == path) {
			files.push(File { scope, path, under: Vec::new() });
		}
	};
	let var = |key: &str| env.path(key).map(|path| cwd.join(path));
	let folder =
		|key: &str, default: &str| var(key).or_else(|| home.as_ref().map(|dir| dir.join(default)));
	match agent {
		"claude" => {
			if let Some(dir) = folder("CLAUDE_CONFIG_DIR", ".claude") {
				add(Scope::User, dir.join("settings.json"));
			}
			// The shared file counts in the session's folder alone; the user's own
			// is kept at the checkout's root, over one an older version left in
			// the folder.
			add(Scope::Project, cwd.join(".claude/settings.json"));
			let name = ".claude/settings.local.json";
			let root = checkout(cwd).filter(|root| Some(root) != home.as_ref() && !cfg!(windows));
			let here = cwd.join(name);
			let path = root.map_or_else(|| here.clone(), |root| root.join(name));
			if path.is_absolute() {
				let under = Some(here).filter(|here| *here != path && here.is_file());
				files.push(File { scope: Scope::Local, path, under: Vec::from_iter(under) });
			}
		},
		"codex" => {
			if let Some(dir) = folder("CODEX_HOME", ".codex") {
				add(Scope::User, dir.join("config.toml"));
			}
			let mut under = codex_project(cwd, home.as_deref());
			let path = under.pop().filter(|path| path.is_absolute());
			if let Some(path) = path.filter(|path| files.iter().all(|file| file.path != *path)) {
				files.push(File { scope: Scope::Project, path, under });
			}
		},
		"copilot" => {
			if let Some(dir) = folder("COPILOT_HOME", ".copilot") {
				add(Scope::User, dir.join("settings.json"));
			}
			if let Some(repo) = cwd.ancestors().find(|dir| dir.join(".git").exists()) {
				add(Scope::Project, repo.join(".github/copilot/settings.json"));
				add(Scope::Local, repo.join(".github/copilot/settings.local.json"));
			}
		},
		"agy" => {
			if let Some(home) = home {
				add(Scope::User, home.join(".gemini/antigravity-cli/settings.json"));
			}
		},
		"vibe" => {
			let own = folder("VIBE_HOME", ".vibe");
			if let Some(dir) = &own {
				add(Scope::User, dir.join("config.toml"));
			}
			// It goes up past the checkout's root and reads the nearest alone: a
			// new one below that would take the place of all there is in it.
			let name = ".vibe/config.toml";
			let stop = own.as_deref().and_then(Path::parent);
			let found = cwd
				.ancestors()
				.take_while(|dir| Some(*dir) != stop)
				.map(|dir| dir.join(name))
				.find(|path| path.is_file());
			add(Scope::Project, found.unwrap_or_else(|| project_file(&[name])));
		},
		"pi" => {
			if let Some(dir) = folder("PI_CODING_AGENT_DIR", ".pi/agent") {
				add(Scope::User, dir.join("settings.json"));
			}
			add(Scope::Project, project_file(&[".pi/settings.json"]));
		},
		"opencode" => {
			if let Some(file) = var("OPENCODE_CONFIG") {
				add(Scope::Custom, file);
			}
			// The folder this names is read in place of the user's own.
			let dir = var("OPENCODE_CONFIG_DIR")
				.or_else(|| Some(folder("XDG_CONFIG_HOME", ".config")?.join("opencode")));
			if let Some(dir) = dir {
				add(Scope::User, dir.join("opencode.json"));
			}
			// The one with comments is read last.
			for file in files.iter_mut().filter(|file| file.scope == Scope::User) {
				let commented = file.path.with_extension("jsonc");
				if commented.is_file() {
					let plain = std::mem::replace(&mut file.path, commented);
					file
						.under
						.extend(Some(plain).filter(|plain| plain.is_file()));
				}
			}
			let mut under = opencode_project(cwd, home.as_deref());
			if let Some(path) = under.pop().filter(|path| path.is_absolute()) {
				files.push(File { scope: Scope::Project, path, under });
			}
		},
		_ => {},
	}
	files
}

/// The instructions agent `agent` gives its model from a file of the user's
/// and one of the project in `cwd`.
pub fn instructions(agent: &str, cwd: &Path, env: Env<'_>) -> Vec<File> {
	let home = env.home();
	let folder = |key: &str, default: &str| {
		env.path(key)
			.map(|path| cwd.join(path))
			.or_else(|| home.as_ref().map(|dir| dir.join(default)))
	};
	let (user, shared) = match agent {
		"claude" => {
			(folder("CLAUDE_CONFIG_DIR", ".claude").map(|dir| dir.join("CLAUDE.md")), "CLAUDE.md")
		},
		"codex" => (folder("CODEX_HOME", ".codex").map(|dir| dir.join("AGENTS.md")), "AGENTS.md"),
		"copilot" => (
			folder("COPILOT_HOME", ".copilot").map(|dir| dir.join("copilot-instructions.md")),
			".github/copilot-instructions.md",
		),
		"opencode" => (
			env.path("OPENCODE_CONFIG_DIR")
				.map(|dir| cwd.join(dir))
				.or_else(|| Some(folder("XDG_CONFIG_HOME", ".config")?.join("opencode")))
				.map(|dir| dir.join("AGENTS.md")),
			"AGENTS.md",
		),
		"agy" => (None, "AGENTS.md"),
		"vibe" => (folder("VIBE_HOME", ".vibe").map(|dir| dir.join("AGENTS.md")), "AGENTS.md"),
		"pi" => {
			(folder("PI_CODING_AGENT_DIR", ".pi/agent").map(|dir| dir.join("AGENTS.md")), "AGENTS.md")
		},
		_ => return Vec::new(),
	};
	let shared = project(cwd, home.as_deref(), &[shared]);
	[(Scope::User, user), (Scope::Project, Some(shared))]
		.into_iter()
		.filter_map(|(scope, path)| Some(File { scope, path: path?, under: Vec::new() }))
		.filter(|file| file.path.is_absolute())
		.collect()
}

/// The setting at `key` in `values`.
pub fn get<'v>(values: &'v Value, key: &[&str]) -> Option<&'v Value> {
	key.iter().try_fold(values, |at, name| at.get(name))
}

/// The file's text; empty when there is none.
fn text(path: &Path) -> Result<String, ConfigError> {
	match fs::read_to_string(path) {
		Ok(text) => Ok(text),
		Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
		Err(error) => Err(error.into()),
	}
}

fn is_toml(path: &Path) -> bool {
	path.extension().is_some_and(|ext| ext == "toml")
}

fn malformed(path: &Path, error: &impl ToString) -> ConfigError {
	ConfigError::Malformed { path: path.to_owned(), error: error.to_string() }
}

fn toml(path: &Path) -> Result<DocumentMut, ConfigError> {
	text(path)?
		.parse()
		.map_err(|error: toml_edit::TomlError| malformed(path, &error.message()))
}

fn json(path: &Path) -> Result<CstRootNode, ConfigError> {
	CstRootNode::parse(&text(path)?, &ParseOptions::default())
		.map_err(|error| malformed(path, &error))
}

/// What the file at `path` sets; nothing when there is none.
///
/// # Errors
///
/// The file can't be read or doesn't parse.
pub fn read(path: &Path) -> Result<Value, ConfigError> {
	if is_toml(path) {
		return Ok(table(toml(path)?.as_table()));
	}
	let root = json(path)?;
	Ok(root
		.to_serde_value()
		.unwrap_or_else(|| Value::Object(serde_json::Map::new())))
}

/// A TOML value as JSON's; a date as its text.
fn json_value(from: &toml_edit::Value) -> Value {
	match from {
		toml_edit::Value::String(s) => s.value().as_str().into(),
		toml_edit::Value::Integer(n) => (*n.value()).into(),
		toml_edit::Value::Float(n) => (*n.value()).into(),
		toml_edit::Value::Boolean(on) => (*on.value()).into(),
		toml_edit::Value::Datetime(at) => at.value().to_string().into(),
		toml_edit::Value::Array(list) => list.iter().map(json_value).collect(),
		toml_edit::Value::InlineTable(fields) => table(fields),
	}
}

/// A TOML table as a JSON object.
fn table(from: &dyn TableLike) -> Value {
	from
		.iter()
		.map(|(key, item)| {
			let item = match item {
				Item::None => Value::Null,
				Item::Value(from) => json_value(from),
				Item::Table(fields) => table(fields),
				Item::ArrayOfTables(list) => list.iter().map(|fields| table(fields)).collect(),
			};
			(key.to_owned(), item)
		})
		.collect()
}

impl File {
	/// What the scope sets, and why the part that can't be read is missing.
	pub fn read(&self) -> (Value, Option<ConfigError>) {
		let mut error = None;
		let mut read = |path: &Path| {
			read(path).unwrap_or_else(|e| {
				error = Some(e);
				Value::Null
			})
		};
		let mut values = Value::Null;
		for path in self.under.iter().chain([&self.path]) {
			merge(&mut values, read(path));
		}
		(values, error)
	}

	/// Sets `key` to `value`, or takes it out so that the agent's default
	/// stands, with the sections it leaves empty: in whichever file of the
	/// scope has it, else in the one that wins.
	///
	/// # Errors
	///
	/// [`set`]'s.
	pub fn set(&self, key: &[&str], value: Option<&Value>) -> Result<(), ConfigError> {
		if value.is_some() {
			return set(self.holds(key)?, key, value);
		}
		for under in &self.under {
			reset(under, key)?;
		}
		reset(&self.path, key)
	}

	/// Adds `item` to the end of the list at `key`: in whichever file of the
	/// scope has it, else in the one that wins.
	///
	/// # Errors
	///
	/// [`push`]'s.
	pub fn push(&self, key: &[&str], item: &Value) -> Result<(), ConfigError> {
		push(self.holds(key)?, key, item)
	}

	/// Takes `item`, entry `at` when it was read, out of the list at `key`,
	/// and the list with its last one.
	///
	/// # Errors
	///
	/// [`take`]'s.
	pub fn take(&self, key: &[&str], at: usize, item: &Value) -> Result<(), ConfigError> {
		let path = self.holds(key)?;
		if alone(path, key, item)? {
			return reset(path, key);
		}
		replace(path, key, at, item, None)
	}

	/// Puts `new` in the place of `item`, entry `at` when it was read, in the
	/// list at `key`.
	///
	/// # Errors
	///
	/// [`push`]'s.
	pub fn swap(
		&self,
		key: &[&str],
		at: usize,
		item: &Value,
		new: &Value,
	) -> Result<(), ConfigError> {
		replace(self.holds(key)?, key, at, item, Some(new))
	}

	/// Moves `item`, entry `at` when it was read, to index `to` in the JSON
	/// list at `key` by swapping the two entries' values while keeping the
	/// surrounding file and comments intact.
	///
	/// # Errors
	///
	/// [`push`]'s.
	pub fn move_item(
		&self,
		key: &[&str],
		at: usize,
		item: &Value,
		to: usize,
	) -> Result<(), ConfigError> {
		let path = self.holds(key)?;
		let Some((name, sections)) = key.split_last() else {
			return Ok(());
		};
		if is_toml(path) {
			return Ok(());
		}
		change(
			path,
			|object| {
				let Some(section) = json_at(object, sections, false).ok()? else {
					return Some(false);
				};
				let Some(prop) = property(&section, name) else {
					return Some(false);
				};
				let entries = prop.array_value()?.elements();
				let read: Vec<_> = entries.iter().map(|entry| entry.to_serde_value()).collect();
				let Some(nth) = place(&read, at, item) else {
					return Some(false);
				};
				if to >= entries.len() || to == nth {
					return Some(false);
				}
				let (Some(a_val), Some(b_val)) = (read[nth].clone(), read[to].clone()) else {
					return Some(false);
				};
				let (a_node, b_node) = (entries[nth].clone(), entries[to].clone());
				replace_cst(&a_node, &b_val)?;
				replace_cst(&b_node, &a_val)?;
				Some(true)
			},
			|_| Some(false),
		)?
		.ok_or_else(|| ConfigError::NoList { path: path.to_owned(), key: key.join(".") })
	}

	/// The scope's file whose `key` counts: the one that wins among those that
	/// have it, else among all.
	fn holds(&self, key: &[&str]) -> Result<&Path, ConfigError> {
		for path in std::iter::once(&self.path).chain(self.under.iter().rev()) {
			if get(&read(path)?, key).is_some() {
				return Ok(path);
			}
		}
		Ok(&self.path)
	}
}

/// Lays `over` on `under`, section by section.
fn merge(under: &mut Value, over: Value) {
	match (under, over) {
		(Value::Object(under), Value::Object(over)) => {
			for (key, value) in over {
				merge(under.entry(key).or_insert(Value::Null), value);
			}
		},
		(_, Value::Null) => {},
		(under, over) => *under = over,
	}
}

/// Sets `key` of the file at `path` to `value`, creating the file, or takes
/// it out. The rest of the file stays as it is, and so do its permissions
/// and a link to it.
///
/// # Errors
///
/// The file can't be read, parsed or written, or a part of `key` isn't a
/// section of settings; the file is then unchanged.
pub fn set(path: &Path, key: &[&str], value: Option<&Value>) -> Result<(), ConfigError> {
	let Some((name, sections)) = key.split_last() else {
		return Ok(());
	};
	if value.is_none()
		&& is_toml(path)
		&& let Some(text) = cut(&text(path)?, sections, name)
	{
		return write(path, &text);
	}
	change(
		path,
		|object| set_json(object, sections, name, value),
		|table| set_toml(table, sections, name, value),
	)?
	.ok_or_else(|| ConfigError::NoSection { path: path.to_owned(), key: key.join(".") })
}

/// Takes `key` out of the file at `path`, and what sections of a JSON file it
/// leaves empty: `OpenCode` goes by an empty one as by any other, in place of
/// the same section of the files under it.
fn reset(path: &Path, key: &[&str]) -> Result<(), ConfigError> {
	let Some((name, sections)) = key.split_last().filter(|_| !is_toml(path)) else {
		return set(path, key, None);
	};
	change(
		path,
		|object| {
			let changed = set_json(object.clone(), sections, name, None)?;
			if changed {
				prune(&object, sections);
			}
			Some(changed)
		},
		|_| None,
	)?
	.ok_or_else(|| ConfigError::NoSection { path: path.to_owned(), key: key.join(".") })
}

/// Takes the section `sections` lead to out of `root` when there is nothing
/// in it, not even a comment, then the one it was in, and so on.
fn prune(root: &CstObject, sections: &[&str]) {
	let Some((name, above)) = sections.split_last() else {
		return;
	};
	let Ok(Some(at)) = json_at(root.clone(), above, false) else {
		return;
	};
	let Some(prop) = property(&at, name) else {
		return;
	};
	let holds = |node: &CstNode| node.is_comment() || node.as_object_prop().is_some();
	if prop
		.object_value()
		.is_some_and(|section| !section.children().iter().any(holds))
	{
		prop.remove();
		prune(root, above);
	}
}

/// The lines `item` under `key` is on in a TOML text, its tables one by one.
fn lines_of(key: &toml_edit::Key, item: &Item, found: &mut Vec<Range<usize>>) -> Option<()> {
	let tables: Vec<&Table> = match item {
		Item::None => return Some(()),
		Item::Value(value) => {
			found.push(key.span()?.start..value.span()?.end);
			return Some(());
		},
		Item::Table(table) => vec![table],
		Item::ArrayOfTables(list) => list.iter().collect(),
	};
	tables
		.into_iter()
		.try_for_each(|table| lines_in(table, found))
}

/// The lines of `table`: its heading's, if it has one, and what is in it.
fn lines_in(table: &Table, found: &mut Vec<Range<usize>>) -> Option<()> {
	if !table.is_dotted() && !table.is_implicit() {
		found.push(table.span()?);
	}
	table
		.iter()
		.try_for_each(|(name, item)| lines_of(table.key(name)?, item, found))
}

/// TOML `text` without the lines of `name` in `sections`, everything else to
/// the letter: what is written above it may be the file's heading, or a
/// setting put aside. `None` when it isn't there or shares its line with
/// others.
fn cut(text: &str, sections: &[&str], name: &str) -> Option<String> {
	let doc = toml_edit::Document::parse(text).ok()?;
	let mut at = doc.as_table();
	let mut found = Vec::new();
	let mut parts = sections.iter().chain([&name]).peekable();
	while let Some(part) = parts.next() {
		let item = at.get(part)?;
		if parts.peek().is_none() {
			lines_of(at.key(part)?, item, &mut found)?;
			break;
		}
		at = match item {
			Item::Table(table) => table,
			Item::ArrayOfTables(list) => {
				let table = list.get(parts.next()?.parse().ok()?)?;
				if parts.peek().is_none() {
					lines_in(table, &mut found)?;
					break;
				}
				table
			},
			_ => return None,
		};
	}
	found.sort_by_key(|lines| lines.start);
	// A byte order mark is no part of the first line.
	let mark = text.len() - text.trim_start_matches('\u{feff}').len();
	let (mut left, mut from) = (String::new(), 0);
	for Range { start, end } in found {
		let start = text[..start].rfind('\n').map_or(mark, |line| line + 1);
		let end = text[end..]
			.find('\n')
			.map_or(text.len(), |line| end + line + 1);
		if start > from {
			join(&mut left, &text[from..start], from > 0);
		}
		from = from.max(end);
	}
	join(&mut left, &text[from..], from > 0);
	Some(left)
}

/// Adds `text` to `left`; where lines between them went (`cut`), without a
/// second empty line in their place.
fn join(left: &mut String, text: &str, cut: bool) {
	let empty = left.is_empty() || left.ends_with("\n\n") || left.ends_with("\n\r\n");
	left.push_str(if cut && empty {
		text.trim_start_matches(['\r', '\n'])
	} else {
		text
	});
}

/// Adds `item` to the end of the list at `key` of the file at `path`, making
/// the list, and the file, when there is none. What is in the list stays as
/// it is written.
///
/// # Errors
///
/// [`set`]'s, or something other than a list is at `key`.
pub fn push(path: &Path, key: &[&str], item: &Value) -> Result<(), ConfigError> {
	let Some((name, sections)) = key.split_last() else {
		return Ok(());
	};
	change(
		path,
		|object| {
			let at = json_at(object, sections, true).ok()??;
			at.array_value_or_create(name)?.append(json_input(item));
			Some(true)
		},
		|table| {
			let at = toml_at(table, sections, true).ok()??;
			if !at.contains_key(name) {
				at.insert(name, Item::Value(toml_edit::Array::new().into()));
			}
			let list = at.get_mut(name)?.as_array_mut()?;
			let mut item = toml_item(item)?.into_value().ok()?;
			if let Some(last) = list
				.len()
				.checked_sub(1)
				.and_then(|last| list.get_mut(last))
			{
				let text = |raw: Option<&toml_edit::RawString>| {
					raw.and_then(|raw| raw.as_str())
						.unwrap_or_default()
						.to_owned()
				};
				let (before, after) = (text(last.decor().prefix()), text(last.decor().suffix()));
				// On a line of its own where the one before it is.
				let before = before
					.rfind('\n')
					.map_or_else(|| " ".to_owned(), |line| before[line..].to_owned());
				last.decor_mut().set_suffix("");
				// That one's comment stays beside it: it is what follows on its
				// line, behind the comma or, without one, before the bracket.
				let comma = list.trailing_comma();
				let rest = if comma {
					text(Some(list.trailing()))
				} else {
					after
				};
				let (beside, rest) = rest.split_at(line_end(&rest));
				let (beside, rest) = if beside.contains('#') {
					(beside, rest)
				} else {
					("", &*format!("{beside}{rest}"))
				};
				let before = if beside.is_empty() || before.starts_with('\n') {
					format!("{beside}{before}")
				} else {
					format!("{beside}\n{before}")
				};
				if comma {
					list.set_trailing(rest);
					*item.decor_mut() = toml_edit::Decor::new(before, "");
				} else {
					*item.decor_mut() = toml_edit::Decor::new(before, rest);
				}
				list.push_formatted(item);
			} else {
				list.push(item);
			}
			Some(true)
		},
	)?
	.ok_or_else(|| ConfigError::NoList { path: path.to_owned(), key: key.join(".") })
}

/// Where the line `text` starts on ends.
fn line_end(text: &str) -> usize {
	text.find('\n').unwrap_or(text.len())
}

/// Takes entry `nth` out of `list` with the comment beside it. The comments
/// beside the others stay beside them, and those above it above what follows.
fn take_out(list: &mut toml_edit::Array, nth: usize) {
	let text = |raw: Option<&toml_edit::RawString>| -> String {
		raw.and_then(|raw| raw.as_str())
			.unwrap_or_default()
			.to_owned()
	};
	let gone = list.remove(nth);
	let above = text(gone.decor().prefix());
	// What stands between the one taken out and what follows it.
	let last = nth == list.len();
	let after = match list.get(nth) {
		Some(next) => text(next.decor().prefix()),
		None if list.trailing_comma() => text(Some(list.trailing())),
		None => text(gone.decor().suffix()),
	};
	let kept = above.rfind('\n').map_or("", |line| &above[..line]);
	let joined = if after.contains('\n') {
		format!("{kept}{}", &after[line_end(&after)..])
	} else if last {
		format!("{kept}{after}")
	} else {
		above
	};
	if let Some(next) = list.get_mut(nth) {
		next.decor_mut().set_prefix(joined);
	} else if list.trailing_comma() {
		list.set_trailing(joined);
	} else if let Some(before) = nth.checked_sub(1).and_then(|before| list.get_mut(before)) {
		before.decor_mut().set_suffix(joined);
	}
}

/// Takes the first entry like `item` out of the list at `key` of the file at
/// `path`, and the list with its last one.
///
/// # Errors
///
/// [`push`]'s.
pub fn take(path: &Path, key: &[&str], item: &Value) -> Result<(), ConfigError> {
	replace(path, key, 0, item, None)
}

/// The place of `item` in `entries`: `at` where it is still there, else that
/// of the first like it. Of rules that say the same the order counts.
fn place(entries: &[Option<Value>], at: usize, item: &Value) -> Option<usize> {
	let same = |entry: &Option<Value>| entry.as_ref() == Some(item);
	let there = entries.get(at).is_some_and(same).then_some(at);
	there.or_else(|| entries.iter().position(same))
}

/// Whether `item` is all there is in the list at `key` of the file at `path`.
fn alone(path: &Path, key: &[&str], item: &Value) -> Result<bool, ConfigError> {
	let values = read(path)?;
	let list = get(&values, key).and_then(Value::as_array);
	Ok(list.is_some_and(|list| *list == [item.clone()]))
}

/// Replaces a JSON CST array entry node with `value` (objects and strings).
fn replace_cst(entry: &jsonc_parser::cst::CstNode, value: &Value) -> Option<()> {
	let input = json_input(value);
	if let Some(node) = entry.as_object() {
		node.replace_with(input)?;
		return Some(());
	}
	entry.as_string_lit()?.replace_with(input)?;
	Some(())
}

/// Puts `new` in the place of `item`, entry `at` when it was read, or without
/// `new` takes it out, and the list with its last one.
fn replace(
	path: &Path,
	key: &[&str],
	at: usize,
	item: &Value,
	new: Option<&Value>,
) -> Result<(), ConfigError> {
	let Some((name, sections)) = key.split_last() else {
		return Ok(());
	};
	// The last one takes the list along, whose lines a reset cuts out.
	if new.is_none() && is_toml(path) && alone(path, key, item)? {
		return set(path, key, None);
	}
	change(
		path,
		|object| {
			let Some(section) = json_at(object, sections, false).ok()? else {
				return Some(false);
			};
			let Some(prop) = property(&section, name) else {
				return Some(false);
			};
			let entries = prop.array_value()?.elements();
			let read: Vec<_> = entries.iter().map(|entry| entry.to_serde_value()).collect();
			let Some(nth) = place(&read, at, item) else {
				return Some(false);
			};
			let last = entries.len() == 1;
			let entry = entries.into_iter().nth(nth)?;
			match new {
				Some(new) => match (entry.as_object(), entry.as_string_lit(), new) {
					// Only what differs: there are comments in it, too.
					(Some(entry), _, Value::Object(fields)) => {
						for (key, value) in fields {
							if item.get(key) != Some(value) {
								set_json(entry.clone(), &[], key, Some(value))?;
							}
						}
						let gone = item
							.as_object()?
							.keys()
							.filter(|key| !fields.contains_key(*key));
						for key in gone {
							set_json(entry.clone(), &[], key, None)?;
						}
					},
					(Some(entry), ..) => entry.replace_with(json_input(new)).map(drop)?,
					(_, Some(entry), _) => entry.replace_with(json_input(new)).map(drop)?,
					_ => return None,
				},
				None if last => prop.remove(),
				None => entry.remove(),
			}
			Some(true)
		},
		|table_| {
			let Some(section) = toml_at(table_, sections, false).ok()? else {
				return Some(false);
			};
			let Some(found) = section.get_mut(name) else {
				return Some(false);
			};
			let list = found.as_array_mut()?;
			let read: Vec<_> = list.iter().map(|entry| Some(json_value(entry))).collect();
			let Some(nth) = place(&read, at, item) else {
				return Some(false);
			};
			match new {
				Some(new) => {
					list.replace(nth, toml_item(new)?.into_value().ok()?);
				},
				None if list.len() == 1 => {
					section.remove(name);
				},
				None => take_out(list, nth),
			}
			Some(true)
		},
	)?
	.ok_or_else(|| ConfigError::NoList { path: path.to_owned(), key: key.join(".") })
}

/// Changes the file at `path` by `json` or `toml`, whichever it is written
/// in; each says whether it changed anything, or `None` when what is there
/// doesn't let it, which is handed back with the file left alone.
fn change(
	path: &Path,
	json: impl FnOnce(CstObject) -> Option<bool>,
	toml: impl FnOnce(&mut Table) -> Option<bool>,
) -> Result<Option<()>, ConfigError> {
	let changed = if is_toml(path) {
		let before = text(path)?;
		// The heading stays on top, whatever comes in at the root.
		let (heading, rest) = before.split_at(heading(&before));
		let mut doc: DocumentMut = rest
			.parse()
			.map_err(|error: toml_edit::TomlError| malformed(path, &error.message()))?;
		let Some(changed) = toml(doc.as_table_mut()) else {
			return Ok(None);
		};
		changed.then(|| {
			let mut text = format!("{heading}{doc}");
			// `toml_edit` ends every line in a line feed alone.
			let ends = before.matches('\n').count();
			if ends > 0 && ends == before.matches("\r\n").count() {
				text = text.replace("\r\n", "\n").replace('\n', "\r\n");
			}
			text
		})
	} else {
		let root = self::json(path)?;
		let Some(changed) = root.object_value_or_create().and_then(json) else {
			return Ok(None);
		};
		changed.then(|| {
			let mut text = root.to_string();
			if !text.ends_with('\n') {
				text.push_str(if text.contains("\r\n") { "\r\n" } else { "\n" });
			}
			text
		})
	};
	if let Some(text) = changed {
		write(path, &text)?;
	}
	Ok(Some(()))
}

/// How much of TOML `text` is its heading: the comments at the top up to the
/// last empty line among them, or all when nothing else is in it.
fn heading(text: &str) -> usize {
	// `toml_edit` drops a byte order mark.
	let mark = text.len() - text.trim_start_matches('\u{feff}').len();
	let (mut at, mut end) = (mark, mark);
	for line in text[mark..].split_inclusive('\n') {
		let bare = line.trim();
		if !bare.is_empty() && !bare.starts_with('#') {
			return end;
		}
		at += line.len();
		if bare.is_empty() {
			end = at;
		}
	}
	if text.ends_with('\n') { at } else { end }
}

/// Puts `text` in the file at `path`.
fn write(path: &Path, text: &str) -> Result<(), ConfigError> {
	// A dotfiles repository's link stays one, also to a file not there yet.
	let target =
		fs::canonicalize(path).unwrap_or_else(|_| match (path.parent(), fs::read_link(path)) {
			(Some(dir), Ok(to)) => dir.join(to),
			_ => path.to_owned(),
		});
	let permissions = fs::metadata(&target).map(|meta| meta.permissions()).ok();
	if permissions.as_ref().is_some_and(fs::Permissions::readonly) {
		return Err(io::Error::from(io::ErrorKind::PermissionDenied).into());
	}
	registry::write_atomic(&target, text.as_bytes())?;
	match permissions {
		Some(permissions) => fs::set_permissions(&target, permissions)?,
		None if path.file_name().is_some_and(|name| name == OWN) => leave_out(path),
		None => {},
	}
	Ok(())
}

/// What the files of the user's own in a project are called, which the agents
/// keep out of Git: there can be keys in them.
const OWN: &str = "settings.local.json";

/// How long Git may take to say whether it ignores a file.
const GIT_WAIT: Duration = Duration::from_secs(5);

/// Has Git ignore `path`, just made in a checkout, as its agent does where it
/// makes the file: by the checkout's own list, which is not in the repository.
fn leave_out(path: &Path) {
	let Some(root) = path.ancestors().find(|dir| dir.join(".git").exists()) else {
		return;
	};
	let git = |args: &[&OsStr]| {
		let mut command = Command::new("git");
		command.arg("-C").arg(root).args(args);
		stencil_os::console::windowless(&mut command);
		stencil_os::bounded::output(command, None, Instant::now() + GIT_WAIT, 64 << 10)
	};
	let ignored = git(&["check-ignore".as_ref(), path.as_os_str()]);
	let list = git(&["rev-parse", "--git-path", "info/exclude"].map(OsStr::new));
	let (Err(Bounded::Failed(_)), Ok(list)) = (ignored, list) else {
		// It is on some list, or there is no Git.
		return;
	};
	let list = root.join(String::from_utf8_lossy(&list).trim_end());
	let Some(name) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
		return;
	};
	let added = fs::read_to_string(&list).or_else(|error| {
		let none = error.kind() == io::ErrorKind::NotFound;
		if none { Ok(String::new()) } else { Err(error) }
	});
	let added = added.and_then(|mut text| {
		if !text.is_empty() && !text.ends_with('\n') {
			text.push('\n');
		}
		text.extend(["/", &name.replace('\\', "/"), "\n"]);
		registry::write_atomic(&list, text.as_bytes())
	});
	if let Err(error) = added {
		tracing::warn!(%error, path = %path.display(), "Git doesn't ignore a new settings file");
	}
}

/// `value` as a JSON file's editor takes it.
fn json_input(value: &Value) -> CstInputValue {
	match value {
		Value::Null => CstInputValue::Null,
		Value::Bool(on) => CstInputValue::Bool(*on),
		Value::Number(n) => CstInputValue::Number(n.to_string()),
		Value::String(s) => CstInputValue::String(s.clone()),
		Value::Array(list) => CstInputValue::Array(list.iter().map(json_input).collect()),
		Value::Object(fields) => CstInputValue::Object(
			fields
				.iter()
				.map(|(k, v)| (k.clone(), json_input(v)))
				.collect(),
		),
	}
}

/// The property `name` of `at` that counts: of several the last, as the agents
/// read it.
fn property(at: &CstObject, name: &str) -> Option<CstObjectProp> {
	at.properties().into_iter().rev().find(|prop| {
		let called = prop.name().and_then(|called| called.decoded_value().ok());
		called.as_deref() == Some(name)
	})
}

/// The object `sections` lead to from `at`; an absent one is made when
/// `make`, else `Ok(None)`. An error: one of them is no object.
fn json_at(mut at: CstObject, sections: &[&str], make: bool) -> Result<Option<CstObject>, ()> {
	for section in sections {
		at = match property(&at, section) {
			Some(prop) => prop.object_value().ok_or(())?,
			None if make => at.object_value_or_create(section).ok_or(())?,
			None => return Ok(None),
		};
	}
	Ok(Some(at))
}

/// Whether anything changed; `None` when a section is no object.
fn set_json(at: CstObject, sections: &[&str], name: &str, value: Option<&Value>) -> Option<bool> {
	let Some(at) = json_at(at, sections, value.is_some()).ok()? else {
		return Some(false);
	};
	match (property(&at, name), value) {
		(Some(prop), Some(value)) => prop.set_value(json_input(value)),
		(Some(_), None) => {
			// Every one, or the one before would count from now on.
			while let Some(prop) = property(&at, name) {
				prop.remove();
			}
		},
		(None, Some(value)) => {
			at.append(name, json_input(value));
		},
		(None, None) => return Some(false),
	}
	Some(true)
}

/// `value` as TOML; `None` for null, which it lacks. An object is a table of
/// its own.
fn toml_item(value: &Value) -> Option<Item> {
	Some(Item::Value(match value {
		Value::Null => return None,
		Value::Bool(on) => (*on).into(),
		Value::Number(n) => match n.as_i64() {
			Some(n) => n.into(),
			None => n.as_f64()?.into(),
		},
		Value::String(s) => s.as_str().into(),
		Value::Array(list) => list
			.iter()
			.map(|value| toml_item(value)?.into_value().ok())
			.collect::<Option<toml_edit::Array>>()?
			.into(),
		Value::Object(fields) => {
			let mut table = Table::new();
			for (key, value) in fields {
				table.insert(key, toml_item(value)?);
			}
			return Some(Item::Table(table));
		},
	}))
}

/// The table at `name` in `at`; where that is a list of tables, the one at
/// the place the next of `rest` says.
fn toml_section<'t>(
	at: &'t mut dyn TableLike,
	name: &str,
	rest: &mut std::slice::Iter<'_, &str>,
) -> Option<&'t mut dyn TableLike> {
	match at.get_mut(name)? {
		Item::ArrayOfTables(list) => {
			let nth = rest.next()?.parse().ok()?;
			Some(list.get_mut(nth)?)
		},
		Item::Value(toml_edit::Value::Array(list)) => {
			let nth: usize = rest.next()?.parse().ok()?;
			Some(list.get_mut(nth)?.as_inline_table_mut()?)
		},
		item => item.as_table_like_mut(),
	}
}

/// The table `sections` lead to; an absent one is made when `make`, else
/// `Ok(None)`. An error: one of them is no table.
fn toml_at<'t>(
	root: &'t mut Table,
	sections: &[&str],
	make: bool,
) -> Result<Option<&'t mut dyn TableLike>, ()> {
	let mut at: &mut dyn TableLike = root;
	let mut sections = sections.iter();
	while let Some(section) = sections.next() {
		if !at.contains_key(section) {
			if !make {
				return Ok(None);
			}
			let mut table = Table::new();
			// Without a heading of its own while it only holds tables.
			table.set_implicit(true);
			at.insert(section, Item::Table(table));
		}
		at = toml_section(at, section, &mut sections).ok_or(())?;
	}
	Ok(Some(at))
}

/// Whether anything changed; `None` when a section is no table. In a list of
/// tables a part of the key is a table's place, or [`APPEND`].
fn set_toml(
	root: &mut Table,
	sections: &[&str],
	name: &str,
	value: Option<&Value>,
) -> Option<bool> {
	if let Some((list, above)) = sections.split_last()
		&& let Ok(Some(at)) = toml_at(root, above, name == APPEND)
	{
		if name == APPEND && !at.contains_key(list) {
			at.insert(list, Item::ArrayOfTables(toml_edit::ArrayOfTables::new()));
		}
		let table = || match toml_item(value?)? {
			Item::Table(table) => Some(table),
			_ => None,
		};
		match at.get_mut(list) {
			Some(Item::ArrayOfTables(tables)) => {
				match name.parse() {
					Ok(nth) if nth < tables.len() && value.is_none() => {
						tables.remove(nth);
					},
					_ if name == APPEND => tables.push(table()?),
					_ => return None,
				}
				return Some(true);
			},
			Some(Item::Value(toml_edit::Value::Array(tables))) => {
				match name.parse() {
					Ok(nth) if nth < tables.len() && value.is_none() => {
						tables.remove(nth);
					},
					_ if name == APPEND => tables.push(table()?.into_inline_table()),
					_ => return None,
				}
				return Some(true);
			},
			_ => {},
		}
	}
	let Some(at) = toml_at(root, sections, value.is_some()).ok()? else {
		return Some(false);
	};
	let Some(value) = value else {
		return Some(at.remove(name).is_some());
	};
	let mut item = toml_item(value)?;
	match at.get_mut(name) {
		Some(old) => {
			// The comment after it stays.
			if let (Some(old), Some(new)) = (old.as_value(), item.as_value_mut()) {
				*new.decor_mut() = old.decor().clone();
			}
			*old = item;
		},
		None => {
			at.insert(name, item);
		},
	}
	Some(true)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn opencode_finds_jsonc_and_honors_overrides_in_a_nested_checkout() {
		let repo = tempfile::tempdir().unwrap();
		let root = repo.path();
		let cwd = root.join("src");
		let config = root.join("user/opencode");
		fs::create_dir_all(&config).unwrap();
		fs::create_dir(root.join(".git")).unwrap();
		fs::create_dir(&cwd).unwrap();
		fs::write(config.join("opencode.jsonc"), "// user").unwrap();
		fs::write(root.join("opencode.jsonc"), "// project").unwrap();
		let var = |key: &str| match key {
			"XDG_CONFIG_HOME" => Some(root.join("user").into_os_string()),
			"OPENCODE_CONFIG" => Some("test.json".into()),
			_ => None,
		};
		let files = files("opencode", &cwd, Env::new(&var));
		let file = |scope| &files.iter().find(|f| f.scope == scope).unwrap().path;
		assert_eq!(file(Scope::Custom), &cwd.join("test.json"));
		assert_eq!(file(Scope::User), &config.join("opencode.jsonc"));
		assert_eq!(file(Scope::Project), &root.join("opencode.jsonc"));
	}

	#[test]
	fn opencodes_own_folder_wins_over_direct_files_and_its_variable_replaces_the_users() {
		let repo = tempfile::tempdir().unwrap();
		let root = repo.path();
		let cwd = root.join("src");
		for dir in [".git", ".opencode", "src", "own", "user/opencode"] {
			fs::create_dir_all(root.join(dir)).unwrap();
		}
		fs::write(root.join("user/opencode/opencode.json"), "{}").unwrap();
		fs::write(cwd.join("opencode.json"), r#"{"model": "a/near", "update": "auto"}"#).unwrap();
		fs::write(root.join(".opencode/opencode.json"), r#"{"model": "a/own"}"#).unwrap();
		let var = |key: &str| match key {
			"XDG_CONFIG_HOME" => Some(root.join("user").into_os_string()),
			"OPENCODE_CONFIG_DIR" => Some(root.join("own").into_os_string()),
			_ => None,
		};
		let files = files("opencode", &cwd, Env::new(&var));
		let paths: Vec<_> = files.iter().map(|file| file.path.clone()).collect();
		assert_eq!(paths, [root.join("own/opencode.json"), root.join(".opencode/opencode.json")]);
		let project = &files[1];
		assert_eq!(project.under, [cwd.join("opencode.json")]);
		let (values, _) = project.read();
		assert_eq!(values, json!({"model": "a/own", "update": "auto"}));
		// Out of every file, or the one under it would come back.
		project.set(&["model"], None).unwrap();
		assert_eq!(get(&project.read().0, &["model"]), None);
		let told = instructions("opencode", &cwd, Env::new(&var));
		assert_eq!(told[0].path, root.join("own/AGENTS.md"));
	}

	#[test]
	fn claudes_project_file_is_the_folders_and_the_local_one_the_main_checkouts() {
		let dir = tempfile::tempdir().unwrap();
		let (main, tree) = (dir.path().join("main"), dir.path().join("tree"));
		let git = main.join(".git/worktrees/tree");
		fs::create_dir_all(&git).unwrap();
		fs::create_dir_all(tree.join("src/.claude")).unwrap();
		fs::write(tree.join(".git"), format!("gitdir: {}\n", git.display())).unwrap();
		let cwd = tree.join("src");
		let none = |_: &str| None;
		let paths = |cwd: &Path| -> Vec<(Scope, PathBuf, usize)> {
			let files = files("claude", cwd, Env::new(&none)).into_iter();
			files
				.map(|file| (file.scope, file.path, file.under.len()))
				.collect()
		};
		let local = main.join(".claude/settings.local.json");
		assert_eq!(paths(&cwd), [
			(Scope::Project, cwd.join(".claude/settings.json"), 0),
			(Scope::Local, local.clone(), 0),
		]);
		// What an older version left in the folder is still read.
		fs::write(cwd.join(".claude/settings.local.json"), "{}").unwrap();
		assert_eq!(paths(&cwd)[1], (Scope::Local, local, 1));
		assert_eq!(paths(dir.path())[1].1, dir.path().join(".claude/settings.local.json"));
	}

	#[test]
	fn two_files_of_a_scope_read_as_one_and_a_change_lands_where_the_setting_is() {
		let dir = tempfile::tempdir().unwrap();
		let (under, path) = (dir.path().join("opencode.json"), dir.path().join("opencode.jsonc"));
		fs::write(&under, r#"{"model": "a/b", "share": "auto", "compaction": {"auto": true}}"#)
			.unwrap();
		fs::write(&path, "{\n\t// mine\n\t\"share\": \"manual\"\n}\n").unwrap();
		let file = File { scope: Scope::User, path: path.clone(), under: vec![under.clone()] };
		let (values, error) = file.read();
		assert!(error.is_none());
		assert_eq!(values["model"], "a/b");
		assert_eq!(values["share"], "manual");
		file
			.set(&["compaction", "auto"], Some(&json!(false)))
			.unwrap();
		file.set(&["share"], Some(&json!("disabled"))).unwrap();
		file.set(&["update"], Some(&json!("notify"))).unwrap();
		assert_eq!(read(&under).unwrap()["compaction"]["auto"], false);
		assert_eq!(read(&under).unwrap()["share"], "auto");
		let top = fs::read_to_string(&path).unwrap();
		assert!(top.contains("// mine"), "{top}");
		assert_eq!(read(&path).unwrap(), json!({"share": "disabled", "update": "notify"}));
		file.set(&["share"], None).unwrap();
		assert_eq!(get(&file.read().0, &["share"]), None);
	}

	#[test]
	fn a_json_change_keeps_comments_order_and_unknown_settings() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("settings.json");
		let before = "{\n  // who pays\n  \"env\": { \"KEY\": \"s\" }, // secret\n  \"theirs\": [1, \
		              2],\n  \"permissions\": {\n    \"defaultMode\": \"plan\", /* for now */\n    \
		              \"allow\": []\n  },\n}\n";
		fs::write(&path, before).unwrap();
		set(&path, &["permissions", "defaultMode"], Some(&json!("auto"))).unwrap();
		assert_eq!(fs::read_to_string(&path).unwrap(), before.replace("\"plan\"", "\"auto\""));
		set(&path, &["sandbox", "enabled"], Some(&json!(true))).unwrap();
		let values = read(&path).unwrap();
		assert_eq!(values["sandbox"]["enabled"], true);
		assert_eq!(values["theirs"], json!([1, 2]));
		set(&path, &["permissions", "defaultMode"], None).unwrap();
		let after = fs::read_to_string(&path).unwrap();
		assert!(after.contains("// who pays") && after.contains("// secret"), "{after}");
		assert_eq!(read(&path).unwrap()["permissions"], json!({"allow": []}));
	}

	#[test]
	fn a_toml_change_keeps_comments_and_goes_above_the_tables() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("config.toml");
		let before = "# mine\nmodel = \"a\" # fast\n\n[model_providers.x]\nname = \"X\"\n";
		fs::write(&path, before).unwrap();
		set(&path, &["model"], Some(&json!("b"))).unwrap();
		assert_eq!(fs::read_to_string(&path).unwrap(), before.replace("\"a\"", "\"b\""));
		set(&path, &["sandbox_mode"], Some(&json!("read-only"))).unwrap();
		set(&path, &["sandbox_workspace_write", "network_access"], Some(&json!(true))).unwrap();
		assert_eq!(
			read(&path).unwrap(),
			json!({
				"model": "b",
				"sandbox_mode": "read-only",
				"model_providers": {"x": {"name": "X"}},
				"sandbox_workspace_write": {"network_access": true},
			})
		);
		set(&path, &["model"], None).unwrap();
		assert_eq!(get(&read(&path).unwrap(), &["model"]), None);
	}

	#[test]
	fn a_list_gains_and_loses_entries_and_keeps_how_the_others_are_written() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("settings.json");
		let before = "{\n  \"permissions\": {\n    \"allow\": [\n      // tests\n      \"Bash(just \
		              *)\", // ours\n      \"Read\"\n    ]\n  }\n}\n";
		fs::write(&path, before).unwrap();
		let allow = ["permissions", "allow"];
		push(&path, &allow, &json!("Edit")).unwrap();
		push(&path, &["permissions", "deny"], &json!("Read(.env)")).unwrap();
		let text = fs::read_to_string(&path).unwrap();
		assert!(text.contains("// tests") && text.contains("// ours"), "{text}");
		let list = |key: &str| read(&path).unwrap()["permissions"][key].clone();
		assert_eq!(list("allow"), json!(["Bash(just *)", "Read", "Edit"]));
		take(&path, &allow, &json!("Read")).unwrap();
		take(&path, &allow, &json!("not there")).unwrap();
		take(&path, &["none", "allow"], &json!("Read")).unwrap();
		assert_eq!(list("allow"), json!(["Bash(just *)", "Edit"]));
		assert!(fs::read_to_string(&path).unwrap().contains("// tests"));
		take(&path, &["permissions", "deny"], &json!("Read(.env)")).unwrap();
		assert_eq!(list("deny"), Value::Null, "the last one takes the list along");

		let path = dir.path().join("config.toml");
		let before = "# mine\nroots = [\n\t\"/a\", # first\n\t\"/b\"\n]\nflat = [\"x\"]\n";
		fs::write(&path, before).unwrap();
		push(&path, &["roots"], &json!("/c")).unwrap();
		push(&path, &["flat"], &json!("y")).unwrap();
		push(&path, &["sandbox", "roots"], &json!("/d")).unwrap();
		let text = fs::read_to_string(&path).unwrap();
		assert!(text.contains("\t\"/b\",\n\t\"/c\"\n]\nflat = [\"x\", \"y\"]\n"), "{text}");
		assert!(text.contains("# first") && text.contains("[sandbox]\nroots = [\"/d\"]"), "{text}");
		take(&path, &["roots"], &json!("/a")).unwrap();
		take(&path, &["sandbox", "roots"], &json!("/d")).unwrap();
		assert_eq!(read(&path).unwrap()["roots"], json!(["/b", "/c"]));
		assert_eq!(get(&read(&path).unwrap(), &["sandbox", "roots"]), None);
	}

	#[test]
	fn an_entry_is_replaced_where_it_stands() {
		let dir = tempfile::tempdir().unwrap();
		let rule = |effect: &str| json!({"action": "bash", "resource": "git *", "effect": effect});
		let path = dir.path().join("opencode.json");
		let before = "{\n  \"permissions\": [\n    // mine\n    { \"action\": \"bash\", \
		              \"resource\": \"git *\", \"effect\": \"ask\" },\n    { \"action\": \"edit\", \
		              \"resource\": \"*\", \"effect\": \"allow\" }\n  ]\n}\n";
		fs::write(&path, before).unwrap();
		replace(&path, &["permissions"], 0, &rule("ask"), Some(&rule("allow"))).unwrap();
		replace(&path, &["permissions"], 0, &rule("ask"), Some(&rule("deny"))).unwrap();
		let text = fs::read_to_string(&path).unwrap();
		assert!(text.contains("// mine"), "{text}");
		let list = read(&path).unwrap()["permissions"].clone();
		assert_eq!(list[0], rule("allow"));
		assert_eq!((list[1]["action"].clone(), list.as_array().unwrap().len()), (json!("edit"), 2));

		let path = dir.path().join("config.toml");
		fs::write(&path, "roots = [\n\t\"/a\", # first\n\t\"/b\",\n]\n").unwrap();
		replace(&path, &["roots"], 0, &json!("/a"), Some(&json!("/c"))).unwrap();
		let text = fs::read_to_string(&path).unwrap();
		assert_eq!(text, "roots = [\n\t\"/c\", # first\n\t\"/b\",\n]\n");
	}

	/// What becomes of `before` in a file called `name` by `change`.
	fn changed(name: &str, before: &str, change: impl FnOnce(&Path)) -> String {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join(name);
		fs::write(&path, before).unwrap();
		change(&path);
		fs::read_to_string(&path).unwrap()
	}

	#[test]
	fn a_reset_in_toml_leaves_what_is_written_above() {
		let reset = |before: &str, key: &[&str]| {
			changed("c.toml", before, |path| set(path, key, None).unwrap())
		};
		let head = "# kept in ~/dotfiles\n\n# model = \"mini\"\n";
		assert_eq!(
			reset(&format!("{head}model = \"a\" # now\nx = 1\n"), &["model"]),
			format!("{head}x = 1\n")
		);
		let last = "[features]\na = true\n# costly\nb = true\n\n[tools]\nx = 1\n";
		assert_eq!(reset(last, &["features", "b"]), last.replace("b = true\n", ""));
		let servers =
			"x = 1\n\n# ---- servers ----\n\n[s.a]\nc = 1\n\n[s.a.env]\nK = \"v\"\n\n[s.b]\nc = 2\n";
		assert_eq!(reset(servers, &["s", "a"]), "x = 1\n\n# ---- servers ----\n\n[s.b]\nc = 2\n");
		assert_eq!(reset("t = { a = 1, b = 2 }\n", &["t", "a"]), "t = { b = 2 }\n");
	}

	#[test]
	fn a_toml_file_keeps_its_heading_on_top_and_its_line_ends() {
		let add = |before: &str| {
			changed("c.toml", before, |path| set(path, &["model"], Some(&json!("b"))).unwrap())
		};
		assert_eq!(
			add("# mine\n\n# on\n[f]\na = 1\n"),
			"# mine\n\nmodel = \"b\"\n# on\n[f]\na = 1\n"
		);
		assert_eq!(add("# mine\n"), "# mine\nmodel = \"b\"\n");
		let crlf =
			"\u{feff}# mine\r\nmodel = \"a\" # now\r\n\r\n[f]\r\nt = \"\"\"\r\nx\r\n\"\"\"\r\n";
		assert_eq!(add(crlf), crlf.replace("\"a\"", "\"b\""));
	}

	#[test]
	fn a_comment_stays_beside_its_entry() {
		let list = "l = [\n  \"/a\", # one\n  \"/b\", # two\n  \"/c\", # three\n]\n";
		for (item, line) in
			[("/a", "  \"/a\", # one\n"), ("/b", "  \"/b\", # two\n"), ("/c", "  \"/c\", # three\n")]
		{
			let after = changed("c.toml", list, |path| take(path, &["l"], &json!(item)).unwrap());
			assert_eq!(after, list.replace(line, ""));
		}
		let add =
			|before: &str| changed("c.toml", before, |path| push(path, &["l"], &json!("/d")).unwrap());
		assert_eq!(add(list), list.replace(']', "  \"/d\",\n]"));
		assert_eq!(add("l = [\n  \"/a\" # one\n]\n"), "l = [\n  \"/a\", # one\n  \"/d\"\n]\n");
	}

	#[test]
	fn of_two_equal_rules_the_one_meant_changes_and_keeps_its_comments() {
		let rule = |effect: &str| json!({"action": "shell", "resource": "git *", "effect": effect});
		let line =
			"    { \"action\": \"shell\", /* CI */ \"resource\": \"git *\", \"effect\": \"ask\" }";
		let other = line.replace("git *", "*");
		let before = format!("{{\n  \"p\": [\n{line},\n{other},\n{line}\n  ]\n}}\n");
		let after = changed("c.jsonc", &before, |path| {
			replace(path, &["p"], 2, &rule("ask"), Some(&rule("deny"))).unwrap();
		});
		assert_eq!(
			after,
			format!("{{\n  \"p\": [\n{line},\n{other},\n{}\n  ]\n}}\n", line.replace("ask", "deny"))
		);
	}

	#[test]
	fn a_reset_takes_the_sections_it_leaves_empty_along() {
		let reset = |before: &str, key: &[&str]| {
			changed("c.jsonc", before, |path| {
				let file = File { scope: Scope::Project, path: path.to_owned(), under: Vec::new() };
				file.set(key, None).unwrap();
			})
		};
		let deep = r#"{"a": {"b": {"c": 1}}, "d": 1}"#;
		assert_eq!(read_text(&reset(deep, &["a", "b", "c"])), json!({"d": 1}));
		assert_eq!(read_text(&reset(deep, &["a", "b", "x"])), read_text(deep));
		let more = r#"{"a": {"b": {"c": 1}, "d": 1}}"#;
		assert_eq!(read_text(&reset(more, &["a", "b", "c"])), json!({"a": {"d": 1}}));
		let told = "{\n  \"a\": {\n    // why\n    \"b\": 1\n  }\n}\n";
		assert!(reset(told, &["a", "b"]).contains("// why"));
		// So does the last entry of a list.
		let list = r#"{"p": {"allow": ["x"]}}"#;
		let after = changed("c.json", list, |path| {
			let file = File { scope: Scope::Project, path: path.to_owned(), under: Vec::new() };
			file.take(&["p", "allow"], 0, &json!("x")).unwrap();
		});
		assert_eq!(read_text(&after), json!({}));
	}

	/// What JSON `text` says.
	fn read_text(text: &str) -> Value {
		serde_json::from_str(text).unwrap()
	}

	#[test]
	fn git_ignores_a_file_of_the_users_own_that_is_made_in_a_checkout() {
		let dir = tempfile::tempdir().unwrap();
		let root = fs::canonicalize(dir.path()).unwrap();
		let git = |args: &[&str]| {
			let run = Command::new("git").arg("-C").arg(&root).args(args).output();
			let run = run.unwrap();
			assert!(run.status.success(), "{run:?}");
			String::from_utf8(run.stdout).unwrap()
		};
		git(&["init", "-q"]);
		let own = root.join("sub/.claude/settings.local.json");
		set(&own, &["env", "KEY"], Some(&json!("s"))).unwrap();
		set(&root.join(".claude/settings.json"), &["model"], Some(&json!("a"))).unwrap();
		assert_eq!(git(&["status", "--porcelain", "-uall"]), "?? .claude/settings.json\n");
		let list = fs::read_to_string(root.join(".git/info/exclude")).unwrap();
		assert!(list.ends_with("/sub/.claude/settings.local.json\n"), "{list}");
		// Once is enough, and one on a list of the user's needs none.
		fs::remove_file(&own).unwrap();
		set(&own, &["model"], Some(&json!("a"))).unwrap();
		assert_eq!(fs::read_to_string(root.join(".git/info/exclude")).unwrap(), list);
	}

	#[test]
	fn of_a_key_given_twice_the_last_is_changed() {
		let twice = r#"{"model": "a", "x": 1, "model": "b"}"#;
		let after =
			changed("c.json", twice, |path| set(path, &["model"], Some(&json!("c"))).unwrap());
		assert_eq!(after, format!("{}\n", twice.replace("\"b\"", "\"c\"")));
		let after = changed("c.json", twice, |path| set(path, &["model"], None).unwrap());
		assert!(!after.contains("model"), "{after}");
	}

	#[test]
	fn vibes_and_codexs_project_files_are_those_they_read() {
		let dir = tempfile::tempdir().unwrap();
		let home = fs::canonicalize(dir.path()).unwrap().join("home");
		let work = home.join("work");
		let (repo, sub, loose) = (work.join("api"), work.join("api/sub"), work.join("notes"));
		for dir in [repo.join(".git"), sub.join(".codex"), repo.join(".codex"), loose.clone()] {
			fs::create_dir_all(dir).unwrap();
		}
		for name in [".vibe/config.toml", ".codex/config.toml"] {
			fs::create_dir_all(work.join(name).parent().unwrap()).unwrap();
			fs::write(work.join(name), "").unwrap();
		}
		let var =
			|key: &str| (key == "HOME" || key == "USERPROFILE").then(|| home.clone().into_os_string());
		let project = |agent: &str, cwd: &Path| {
			let mut files = files(agent, cwd, Env::new(&var)).into_iter();
			files.find(|file| file.scope == Scope::Project).unwrap()
		};
		// Vibe reads the nearest alone, past the checkout's root.
		assert_eq!(project("vibe", &repo).path, work.join(".vibe/config.toml"));
		// Codex stays in the checkout, or without one in the folder.
		assert_eq!(project("codex", &repo).path, repo.join(".codex/config.toml"));
		assert_eq!(project("codex", &loose).path, loose.join(".codex/config.toml"));
		for dir in [&repo, &sub] {
			fs::write(dir.join(".codex/config.toml"), "").unwrap();
		}
		let file = project("codex", &sub);
		assert_eq!(
			(file.path, file.under),
			(sub.join(".codex/config.toml"), vec![repo.join(".codex/config.toml")])
		);
	}

	#[cfg(unix)]
	#[test]
	fn a_link_to_a_file_not_there_yet_stays_and_a_read_only_file_is_not_written() {
		use std::os::unix::fs::PermissionsExt as _;
		let dir = tempfile::tempdir().unwrap();
		let link = dir.path().join("settings.json");
		std::os::unix::fs::symlink("dotfiles.json", &link).unwrap();
		set(&link, &["model"], Some(&json!("a"))).unwrap();
		assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
		let real = dir.path().join("dotfiles.json");
		assert_eq!(read(&real).unwrap(), json!({"model": "a"}));
		fs::set_permissions(&real, fs::Permissions::from_mode(0o444)).unwrap();
		set(&link, &["model"], Some(&json!("b"))).unwrap_err();
		assert_eq!(read(&real).unwrap(), json!({"model": "a"}));
	}

	#[test]
	fn only_a_list_takes_an_entry() {
		let dir = tempfile::tempdir().unwrap();
		for (name, text) in [("a.json", r#"{"allow": "all"}"#), ("a.toml", "allow = \"all\"\n")] {
			let path = dir.path().join(name);
			fs::write(&path, text).unwrap();
			for change in [push, take] {
				let error = change(&path, &["allow"], &json!("x")).unwrap_err();
				assert!(matches!(error, ConfigError::NoList { .. }), "{name}: {error}");
			}
			assert_eq!(fs::read_to_string(&path).unwrap(), text);
		}
	}

	#[test]
	fn a_file_that_does_not_parse_is_left_alone() {
		let dir = tempfile::tempdir().unwrap();
		for (name, text) in [("a.json", "{\"model\": "), ("a.toml", "model = "), ("b.json", "[1]")] {
			let path = dir.path().join(name);
			fs::write(&path, text).unwrap();
			set(&path, &["model"], Some(&json!("x"))).unwrap_err();
			assert_eq!(fs::read_to_string(&path).unwrap(), text);
		}
		let path = dir.path().join("c.json");
		fs::write(&path, r#"{"sandbox": true}"#).unwrap();
		let error = set(&path, &["sandbox", "enabled"], Some(&json!(true))).unwrap_err();
		assert!(matches!(error, ConfigError::NoSection { .. }));
		assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"sandbox": true}"#);
	}

	#[test]
	fn a_missing_file_is_created_only_by_a_value() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join(".codex/config.toml");
		set(&path, &["model"], None).unwrap();
		assert!(!path.exists());
		set(&path, &["features", "memories"], Some(&json!(true))).unwrap();
		assert_eq!(read(&path).unwrap(), json!({"features": {"memories": true}}));
	}

	#[cfg(unix)]
	#[test]
	fn a_linked_file_stays_a_link_and_keeps_its_permissions() {
		use std::os::unix::fs::PermissionsExt as _;
		let dir = tempfile::tempdir().unwrap();
		let (real, link) = (dir.path().join("dotfiles.json"), dir.path().join("settings.json"));
		fs::write(&real, "{}").unwrap();
		fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
		std::os::unix::fs::symlink(&real, &link).unwrap();
		set(&link, &["model"], Some(&json!("opus"))).unwrap();
		assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
		assert_eq!(read(&real).unwrap(), json!({"model": "opus"}));
		assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o644);
	}

	#[test]
	fn pi_files_and_instructions_follow_pi_coding_agent_dir() {
		let dir = tempfile::tempdir().unwrap();
		let home = fs::canonicalize(dir.path()).unwrap().join("home");
		let repo = home.join("repo");
		fs::create_dir_all(repo.join(".git")).unwrap();
		let custom = home.join("custom-pi");
		let var_none =
			|key: &str| (key == "HOME" || key == "USERPROFILE").then(|| home.clone().into_os_string());
		let found = files("pi", &repo, Env::new(&var_none));
		assert_eq!(found[0].scope, Scope::User);
		assert_eq!(found[0].path, home.join(".pi/agent/settings.json"));
		assert_eq!(found[1].scope, Scope::Project);
		assert_eq!(found[1].path, repo.join(".pi/settings.json"));
		let docs = instructions("pi", &repo, Env::new(&var_none));
		assert_eq!(docs[0].path, home.join(".pi/agent/AGENTS.md"));
		assert_eq!(docs[1].path, repo.join("AGENTS.md"));

		let var_custom = |key: &str| match key {
			"HOME" | "USERPROFILE" => Some(home.clone().into_os_string()),
			"PI_CODING_AGENT_DIR" => Some(custom.clone().into_os_string()),
			_ => None,
		};
		let found = files("pi", &repo, Env::new(&var_custom));
		assert_eq!(found[0].path, custom.join("settings.json"));
		let docs = instructions("pi", &repo, Env::new(&var_custom));
		assert_eq!(docs[0].path, custom.join("AGENTS.md"));
	}

	#[test]
	fn move_item_reorders_jsonc_list_and_keeps_comments() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("opencode.jsonc");
		let before = r#"{
  // keep this
  "permissions": [
    { "action": "shell", "resource": "*", "effect": "ask" },
    { "action": "shell", "resource": "git status *", "effect": "allow" },
    { "action": "read", "resource": ".env", "effect": "deny" }
  ]
}
"#;
		fs::write(&path, before).unwrap();
		let file = File { scope: Scope::User, path: path.clone(), under: Vec::new() };
		let second = json!({ "action": "shell", "resource": "git status *", "effect": "allow" });
		file.move_item(&["permissions"], 1, &second, 0).unwrap();
		let text = fs::read_to_string(&path).unwrap();
		assert!(text.contains("// keep this"), "{text}");
		let val = read(&path).unwrap();
		let list = val["permissions"].as_array().unwrap();
		assert_eq!(list[0]["resource"], "git status *");
		assert_eq!(list[1]["resource"], "*");
		assert_eq!(list[2]["resource"], ".env");
		// Moving back down restores the original order.
		file.move_item(&["permissions"], 0, &second, 1).unwrap();
		let val = read(&path).unwrap();
		assert_eq!(val["permissions"][1]["resource"], "git status *");
		// Out-of-bounds is a clean no-op.
		file.move_item(&["permissions"], 0, &list[0], 99).unwrap();
	}
}
