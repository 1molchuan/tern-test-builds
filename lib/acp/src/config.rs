//! The built-in agents' own configuration: which files hold it on this
//! machine, and reading or changing one setting in them.
//!
//! An agent merges several files ([`files`]), the more specific over the
//! others. [`set`] changes a single key and leaves everything else as the
//! user wrote it: comments, order, spacing, settings nobody here knows. A
//! file that doesn't parse is never written.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use jsonc_parser::{
	ParseOptions,
	cst::{CstInputValue, CstObject, CstRootNode},
};
use serde_json::Value;
use stencil_os::user::Env;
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
	/// The folder `OPENCODE_CONFIG_DIR` names.
	Directory,
}

impl Scope {
	/// Its id.
	pub const fn id(self) -> &'static str {
		match self {
			Self::User => "user",
			Self::Custom => "custom",
			Self::Project => "project",
			Self::Local => "local",
			Self::Directory => "directory",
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
	/// A file of the same scope the agent reads before this one, which wins
	/// (an `opencode.json` beside an `opencode.jsonc`).
	pub under: Option<PathBuf>,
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
	/// A file operation failed.
	#[error("{0}")]
	Io(#[from] io::Error),
}

/// A project can have its own settings below the checkout root. Prefer
/// the nearest existing file, otherwise offer a new one at the root.
pub(crate) fn project(cwd: &Path, home: Option<&Path>, names: &[&str]) -> PathBuf {
	for dir in cwd.ancestors() {
		if Some(dir) == home {
			break;
		}
		if let Some(file) = names
			.iter()
			.map(|name| dir.join(name))
			.find(|p| p.is_file())
		{
			return file;
		}
		if dir.join(".git").exists() {
			return dir.join(names[0]);
		}
	}
	cwd.join(names[0])
}

/// The configuration files of built-in agent `agent` for a session in `cwd`,
/// each scope once, the user's first among those every agent has.
pub fn files(agent: &str, cwd: &Path, env: Env<'_>) -> Vec<File> {
	let home = env.home();
	let project_file = |names: &[&str]| project(cwd, home.as_deref(), names);
	let mut files = Vec::<File>::new();
	let mut add = |scope, path: PathBuf| {
		if path.is_absolute() && !files.iter().any(|file| file.path == path) {
			files.push(File { scope, path, under: None });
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
			add(Scope::Project, project_file(&[".claude/settings.json"]));
			add(Scope::Local, project_file(&[".claude/settings.local.json"]));
		},
		"codex" => {
			if let Some(dir) = folder("CODEX_HOME", ".codex") {
				add(Scope::User, dir.join("config.toml"));
			}
			add(Scope::Project, project_file(&[".codex/config.toml"]));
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
			if let Some(dir) = folder("VIBE_HOME", ".vibe") {
				add(Scope::User, dir.join("config.toml"));
			}
			add(Scope::Project, project_file(&[".vibe/config.toml"]));
		},
		"opencode" => {
			if let Some(file) = var("OPENCODE_CONFIG") {
				add(Scope::Custom, file);
			}
			if let Some(dir) = var("OPENCODE_CONFIG_DIR") {
				add(Scope::Directory, dir.join("opencode.json"));
			}
			if let Some(dir) = folder("XDG_CONFIG_HOME", ".config") {
				add(Scope::User, dir.join("opencode/opencode.json"));
			}
			add(
				Scope::Project,
				project_file(&[
					"opencode.json",
					"opencode.jsonc",
					".opencode/opencode.json",
					".opencode/opencode.jsonc",
				]),
			);
			// The one with comments is read last.
			for file in &mut files {
				let commented = file.path.with_extension("jsonc");
				if file.scope != Scope::Custom && file.path != commented && commented.is_file() {
					let plain = std::mem::replace(&mut file.path, commented);
					file.under = plain.is_file().then_some(plain);
				}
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
			folder("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("opencode/AGENTS.md")),
			"AGENTS.md",
		),
		"agy" => (None, "AGENTS.md"),
		"vibe" => (folder("VIBE_HOME", ".vibe").map(|dir| dir.join("AGENTS.md")), "AGENTS.md"),
		_ => return Vec::new(),
	};
	let shared = project(cwd, home.as_deref(), &[shared]);
	[(Scope::User, user), (Scope::Project, Some(shared))]
		.into_iter()
		.filter_map(|(scope, path)| Some(File { scope, path: path?, under: None }))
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

/// TOML's values as JSON's; a date as its text.
fn table(from: &dyn TableLike) -> Value {
	fn value(from: &toml_edit::Value) -> Value {
		match from {
			toml_edit::Value::String(s) => s.value().as_str().into(),
			toml_edit::Value::Integer(n) => (*n.value()).into(),
			toml_edit::Value::Float(n) => (*n.value()).into(),
			toml_edit::Value::Boolean(on) => (*on.value()).into(),
			toml_edit::Value::Datetime(at) => at.value().to_string().into(),
			toml_edit::Value::Array(list) => list.iter().map(value).collect(),
			toml_edit::Value::InlineTable(fields) => table(fields),
		}
	}
	from
		.iter()
		.map(|(key, item)| {
			let item = match item {
				Item::None => Value::Null,
				Item::Value(from) => value(from),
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
		let mut values = self.under.as_deref().map_or(Value::Null, &mut read);
		merge(&mut values, read(&self.path));
		(values, error)
	}

	/// Sets `key` to `value`, or takes it out so that the agent's default
	/// stands: in whichever file of the scope has it, else in the one that
	/// wins.
	///
	/// # Errors
	///
	/// [`set`]'s.
	pub fn set(&self, key: &[&str], value: Option<&Value>) -> Result<(), ConfigError> {
		if let Some(under) = &self.under
			&& get(&read(under)?, key).is_some()
		{
			if value.is_some() && get(&read(&self.path)?, key).is_some() {
				return set(&self.path, key, value);
			}
			set(under, key, value)?;
			if value.is_some() {
				return Ok(());
			}
		}
		set(&self.path, key, value)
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
	let no_section = || ConfigError::NoSection { path: path.to_owned(), key: key.join(".") };
	let changed = if is_toml(path) {
		let mut doc = toml(path)?;
		let found = set_toml(doc.as_table_mut(), sections, name, value).ok_or_else(no_section)?;
		found.then(|| doc.to_string())
	} else {
		let root = json(path)?;
		let object = root.object_value_or_create().ok_or_else(no_section)?;
		let found = set_json(object, sections, name, value).ok_or_else(no_section)?;
		found.then(|| {
			let mut text = root.to_string();
			if !text.ends_with('\n') {
				text.push('\n');
			}
			text
		})
	};
	let Some(text) = changed else {
		return Ok(());
	};
	// A dotfiles repository's link stays one.
	let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
	let permissions = fs::metadata(&target).map(|meta| meta.permissions()).ok();
	registry::write_atomic(&target, text.as_bytes())?;
	if let Some(permissions) = permissions {
		fs::set_permissions(&target, permissions)?;
	}
	Ok(())
}

/// Whether anything changed; `None` when a section is no object.
fn set_json(
	mut at: CstObject,
	sections: &[&str],
	name: &str,
	value: Option<&Value>,
) -> Option<bool> {
	fn input(value: &Value) -> CstInputValue {
		match value {
			Value::Null => CstInputValue::Null,
			Value::Bool(on) => CstInputValue::Bool(*on),
			Value::Number(n) => CstInputValue::Number(n.to_string()),
			Value::String(s) => CstInputValue::String(s.clone()),
			Value::Array(list) => CstInputValue::Array(list.iter().map(input).collect()),
			Value::Object(fields) => {
				CstInputValue::Object(fields.iter().map(|(k, v)| (k.clone(), input(v))).collect())
			},
		}
	}
	for section in sections {
		at = match value {
			Some(_) => at.object_value_or_create(section)?,
			None => match at.get(section) {
				Some(prop) => prop.object_value()?,
				None => return Some(false),
			},
		};
	}
	match (at.get(name), value) {
		(Some(prop), Some(value)) => prop.set_value(input(value)),
		(Some(prop), None) => prop.remove(),
		(None, Some(value)) => {
			at.append(name, input(value));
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
	fn two_files_of_a_scope_read_as_one_and_a_change_lands_where_the_setting_is() {
		let dir = tempfile::tempdir().unwrap();
		let (under, path) = (dir.path().join("opencode.json"), dir.path().join("opencode.jsonc"));
		fs::write(&under, r#"{"model": "a/b", "share": "auto", "compaction": {"auto": true}}"#)
			.unwrap();
		fs::write(&path, "{\n\t// mine\n\t\"share\": \"manual\"\n}\n").unwrap();
		let file = File { scope: Scope::User, path: path.clone(), under: Some(under.clone()) };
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
}
