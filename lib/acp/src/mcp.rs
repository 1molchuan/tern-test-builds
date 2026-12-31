//! The MCP servers in the built-in agents' own configuration: listing them,
//! turning one off, adding and removing one.
//!
//! Every agent keeps the same facts under names of its own ([`Style`]). What
//! a server is given in secret (its environment, its headers) is written and
//! never read back out: [`Server::summary`] leaves it out.

use std::{
	fs,
	path::{Path, PathBuf},
};

use serde_json::{Map, Value, json};
use stencil_os::user::Env;

use crate::config::{self, ConfigError, Scope};

/// Why the servers couldn't be changed.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
	/// It names no server and command or address.
	#[error("{}", stencil_i18n::tr!("mcp.usage"))]
	Usage,
	/// The name has characters an agent doesn't take.
	#[error("{}", stencil_i18n::tr!("mcp.name", name = _0.as_str()))]
	Name(String),
	/// There is one of this name.
	#[error("{}", stencil_i18n::tr!("mcp.taken", name = _0.as_str()))]
	Taken(String),
	/// This file turns it off, for others too.
	#[error("{}", stencil_i18n::tr!("mcp.elsewhere", path = _0.display().to_string()))]
	Elsewhere(PathBuf),
	/// The file couldn't be read or changed.
	#[error(transparent)]
	Config(#[from] ConfigError),
}

/// How an agent writes a server down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
	Claude,
	Codex,
	Copilot,
	Antigravity,
	OpenCode,
	Vibe,
}

/// A list of the servers turned off, for an agent that keeps such.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Off {
	/// Its file.
	path: PathBuf,
	/// Where in it.
	at:   Vec<String>,
	/// It speaks for the user alone, and here alone.
	own:  bool,
}

/// A file with servers in it, there or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
	/// Whom it speaks for.
	pub scope: Scope,
	/// Where it is.
	pub path:  PathBuf,
	/// The user may edit it: it isn't the agent's own state.
	pub plain: bool,
	style:     Style,
	/// Where in it the servers are.
	at:        Vec<String>,
	/// The lists of those turned off; a server is on when it is on none, and
	/// turned off on the first.
	off:       Vec<Off>,
}

/// What a server is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
	/// A program and its arguments.
	Command(Vec<String>),
	/// An address.
	Url(String),
}

/// A server an agent has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Server {
	/// Its name.
	pub name: String,
	/// What it is.
	pub run:  Run,
	/// Whether the agent starts it.
	pub on:   bool,
	/// Where in the file it is.
	at:       Vec<String>,
}

/// A server to add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct New {
	name:    String,
	run:     Run,
	env:     Vec<(String, String)>,
	headers: Vec<(String, String)>,
}

fn owned(parts: &[&str]) -> Vec<String> {
	parts.iter().map(|&part| part.to_owned()).collect()
}

fn borrowed(parts: &[String]) -> Vec<&str> {
	parts.iter().map(String::as_str).collect()
}

/// The files agent `agent` reads servers from in a session in `cwd`.
pub fn sources(agent: &str, cwd: &Path, env: Env<'_>) -> Vec<Source> {
	let Some(home) = env.home() else {
		return Vec::new();
	};
	let folder = |key: &str, default: &str| {
		env.path(key)
			.map_or_else(|| home.join(default), |path| cwd.join(path))
	};
	let source = |scope, path: PathBuf, style, at: &[&str]| Source {
		scope,
		path,
		plain: true,
		style,
		at: owned(at),
		off: Vec::new(),
	};
	let configured = |style, at: &[&str]| -> Vec<Source> {
		config::files(agent, cwd, env)
			.into_iter()
			.flat_map(|file| {
				let scope = file.scope;
				std::iter::once(file.path)
					.chain(file.under.into_iter().rev())
					.map(move |path| source(scope, path, style, at))
			})
			.collect()
	};
	let mut sources = match agent {
		"claude" => {
			let state = env
				.path("CLAUDE_CONFIG_DIR")
				.map_or_else(|| home.clone(), |dir| cwd.join(dir))
				.join(".claude.json");
			let mut found = vec![source(Scope::User, state.clone(), Style::Claude, &["mcpServers"])];
			let mut shared = source(
				Scope::Project,
				config::project(cwd, Some(&home), &[".mcp.json"]),
				Style::Claude,
				&["mcpServers"],
			);
			let mut files = config::files(agent, cwd, env);
			files.sort_by_key(|file| file.scope != Scope::Local);
			let lists = files.into_iter().flat_map(|file| {
				let paths = std::iter::once(file.path).chain(file.under);
				paths.map(move |path| Off {
					path,
					at: owned(&["disabledMcpjsonServers"]),
					own: file.scope == Scope::Local,
				})
			});
			shared.off = lists.collect();
			found.push(shared);
			// It knows a project by its checkout's path; which one it takes for
			// a linked worktree is its own affair.
			let root = cwd.ancestors().find(|dir| dir.join(".git").exists());
			if root.is_none_or(|root| root.join(".git").is_dir())
				&& let Ok(root) = fs::canonicalize(root.unwrap_or(cwd))
				&& let Some(root) = root.to_str()
			{
				let at = ["projects", root, "mcpServers"];
				found.push(source(Scope::Local, state.clone(), Style::Claude, &at));
				for source in found.iter_mut().filter(|source| source.path == state) {
					let at = owned(&["projects", root, "disabledMcpServers"]);
					source.off = vec![Off { path: state.clone(), at, own: true }];
				}
			}
			for source in &mut found {
				source.plain = source.path != state;
			}
			found
		},
		"copilot" => {
			let dir = folder("COPILOT_HOME", ".copilot");
			let at = &["mcpServers"];
			let mut found = vec![source(Scope::User, dir.join("mcp-config.json"), Style::Copilot, at)];
			let shared = config::project(cwd, Some(&home), &[".github/mcp.json"]);
			found.push(source(Scope::Project, shared, Style::Copilot, at));
			// It reads both; this one is for a checkout of one's own.
			let own = config::project(cwd, Some(&home), &[".mcp.json"]);
			if own.is_file() {
				found.push(source(Scope::Project, own, Style::Copilot, at));
			}
			for source in &mut found {
				let at = owned(&["disabledMcpServers"]);
				source.off = vec![Off { path: dir.join("settings.json"), at, own: true }];
			}
			found
		},
		"agy" => {
			let path = home.join(".gemini/config/mcp_config.json");
			vec![source(Scope::User, path, Style::Antigravity, &["mcpServers"])]
		},
		"codex" => configured(Style::Codex, &["mcp_servers"]),
		"vibe" => configured(Style::Vibe, &["mcp_servers"]),
		"opencode" => configured(Style::OpenCode, &["mcp", "servers"]),
		_ => Vec::new(),
	};
	sources.retain(|source| source.path.is_absolute());
	sources
}

/// `value`'s text, or those in its list.
fn texts(value: Option<&Value>) -> Vec<String> {
	match value {
		Some(Value::String(text)) => vec![text.clone()],
		Some(Value::Array(list)) => list
			.iter()
			.filter_map(|item| Some(item.as_str()?.to_owned()))
			.collect(),
		_ => Vec::new(),
	}
}

impl Server {
	/// The server `entry` describes, at `at`; `None` when it is none.
	fn of(name: &str, entry: &Value, at: Vec<String>) -> Option<Self> {
		let url = ["url", "serverUrl", "httpUrl"]
			.iter()
			.find_map(|key| entry.get(key)?.as_str());
		let run = if let Some(url) = url {
			Run::Url(url.to_owned())
		} else {
			let mut command = texts(entry.get("command"));
			command.extend(texts(entry.get("args")));
			if command.is_empty() {
				return None;
			}
			Run::Command(command)
		};
		let flag = |key: &str| entry.get(key).and_then(Value::as_bool);
		let on = flag("enabled").unwrap_or(true) && !flag("disabled").unwrap_or(false);
		Some(Self { name: name.to_owned(), run, on, at })
	}

	/// What it is in a few words, without what may be secret in it: a program
	/// and what it runs, or an address without its user and query.
	pub fn summary(&self) -> String {
		match &self.run {
			Run::Command(command) => {
				let program = command.first().map_or("", String::as_str);
				let program = program.rsplit(['/', '\\']).next().unwrap_or(program);
				let what = command
					.iter()
					.skip(1)
					.find(|arg| !arg.starts_with('-') && !arg.contains('='));
				what.map_or_else(|| program.to_owned(), |what| format!("{program} {what}"))
			},
			Run::Url(url) => {
				let url = url.split(['?', '#']).next().unwrap_or_default();
				match url.split_once("://") {
					Some((scheme, rest)) => {
						let (host, path) = rest.split_once('/').map_or((rest, ""), |(h, p)| (h, p));
						let host = host.rsplit('@').next().unwrap_or(host);
						format!("{scheme}://{host}/{path}")
							.trim_end_matches('/')
							.to_owned()
					},
					None => url.to_owned(),
				}
			},
		}
	}
}

impl Source {
	/// The names on each list of servers turned off.
	fn listed(&self) -> Result<Vec<(&Off, Vec<String>)>, ConfigError> {
		let lists = self.off.iter();
		lists
			.map(|off| {
				let values = config::read(&off.path)?;
				Ok((off, texts(config::get(&values, &borrowed(&off.at)))))
			})
			.collect()
	}

	/// The servers in it.
	///
	/// # Errors
	///
	/// It can't be read or doesn't parse.
	pub fn servers(&self) -> Result<Vec<Server>, ConfigError> {
		let values = config::read(&self.path)?;
		let at = |more: &str| {
			let mut at = self.at.clone();
			at.push(more.to_owned());
			at
		};
		let mut servers = Vec::new();
		match config::get(&values, &borrowed(&self.at)) {
			Some(Value::Object(entries)) => {
				servers.extend(
					entries
						.iter()
						.filter_map(|(name, entry)| Server::of(name, entry, at(name))),
				);
			},
			Some(Value::Array(entries)) => {
				servers.extend(entries.iter().enumerate().filter_map(|(nth, entry)| {
					Server::of(entry.get("name")?.as_str()?, entry, at(&nth.to_string()))
				}));
			},
			_ => {},
		}
		// Before 2.4 they were right under `mcp`.
		if self.style == Style::OpenCode
			&& let Some(Value::Object(entries)) = values.get("mcp")
		{
			servers.extend(
				entries
					.iter()
					.filter(|(name, _)| !matches!(name.as_str(), "servers" | "timeout"))
					.filter_map(|(name, entry)| Server::of(name, entry, owned(&["mcp", name]))),
			);
		}
		let off = self.listed()?;
		for server in &mut servers {
			server.on &= !off.iter().any(|(_, names)| names.contains(&server.name));
		}
		Ok(servers)
	}

	/// Whether [`Self::turn`] can turn its servers on and off.
	pub const fn turns(&self) -> bool {
		!matches!(self.style, Style::Claude) || !self.off.is_empty()
	}

	/// `server` as the file has it now: another program may have moved it in
	/// a list since it was read.
	fn now(&self, server: &Server) -> Result<Option<Server>, ConfigError> {
		let servers = self.servers()?;
		let same = |s: &&Server| s.name == server.name && s.at == server.at;
		let found = servers.iter().find(same);
		let found = found.or_else(|| servers.iter().find(|s| s.name == server.name));
		Ok(found.cloned())
	}

	/// Takes `server` off the user's own lists of those turned off.
	fn unlist(&self, server: &Server) -> Result<(), ConfigError> {
		let name = Value::from(server.name.as_str());
		for (off, names) in self.listed()?.into_iter().filter(|(off, _)| off.own) {
			let times = names.iter().filter(|listed| **listed == server.name);
			times
				.into_iter()
				.try_for_each(|_| config::take(&off.path, &borrowed(&off.at), &name))?;
		}
		Ok(())
	}

	/// Turns `server` on or off.
	///
	/// # Errors
	///
	/// The file can't be read or changed, or another turns it off, for others
	/// than this user or beyond this project.
	pub fn turn(&self, server: &Server, on: bool) -> Result<(), McpError> {
		if let Some(first) = self.off.first() {
			let mut lists = self.listed()?.into_iter();
			let listed = lists.find(|(off, names)| names.contains(&server.name) && (!on || !off.own));
			return match listed {
				Some((off, _)) if on => Err(McpError::Elsewhere(off.path.clone())),
				None if on => Ok(self.unlist(server)?),
				Some(_) => Ok(()),
				None => {
					let name = Value::from(server.name.as_str());
					Ok(config::push(&first.path, &borrowed(&first.at), &name)?)
				},
			};
		}
		let Some(server) = &self.now(server)? else {
			return Ok(());
		};
		// What an agent's older or newer format calls it, if it is there.
		let old = server.at.len() == 2 && self.style == Style::OpenCode;
		let (key, value) = if self.style == Style::Codex || old {
			("enabled", on)
		} else {
			("disabled", !on)
		};
		let mut at = borrowed(&server.at);
		at.push(key);
		// On is what stands without it.
		let value = (!on).then_some(Value::Bool(value));
		Ok(config::set(&self.path, &at, value.as_ref())?)
	}

	/// Takes `server` out of the file.
	///
	/// # Errors
	///
	/// The file can't be read or changed.
	pub fn remove(&self, server: &Server) -> Result<(), McpError> {
		if let Some(now) = self.now(server)? {
			config::set(&self.path, &borrowed(&now.at), None)?;
		}
		// One added under the name later isn't off from the start.
		Ok(self.unlist(server)?)
	}

	/// Writes `new` to the file.
	///
	/// # Errors
	///
	/// It has one of that name, or can't be read or changed.
	pub fn add(&self, new: &New) -> Result<(), McpError> {
		let servers = self.servers()?;
		if servers.iter().any(|server| server.name == new.name) {
			return Err(McpError::Taken(new.name.clone()));
		}
		let mut at = borrowed(&self.at);
		at.push(if self.style == Style::Vibe {
			config::APPEND
		} else {
			&new.name
		});
		Ok(config::set(&self.path, &at, Some(&new.entry(self.style)))?)
	}
}

/// `text` as a shell splits it into words, without expanding anything;
/// `None` when a quote isn't closed.
fn words(text: &str) -> Option<Vec<String>> {
	let mut words = Vec::new();
	let mut word: Option<String> = None;
	let mut quote = None;
	let mut chars = text.chars();
	while let Some(c) = chars.next() {
		match (quote, c) {
			(Some(open), _) if c == open => quote = None,
			(Some('"') | None, '\\') => word.get_or_insert_default().push(chars.next()?),
			(None, '"' | '\'') => {
				quote = Some(c);
				word.get_or_insert_default();
			},
			(None, _) if c.is_whitespace() => words.extend(word.take()),
			_ => word.get_or_insert_default().push(c),
		}
	}
	words.extend(word);
	quote.is_none().then_some(words)
}

impl New {
	/// A server as the agents' own `mcp add` takes it: `[-e KEY=VALUE]… [-H
	/// 'NAME: VALUE']… NAME COMMAND|URL [ARG…]`.
	///
	/// # Errors
	///
	/// It is something else, or no agent takes the name.
	pub fn parse(text: &str) -> Result<Self, McpError> {
		let mut words = words(text).ok_or(McpError::Usage)?.into_iter().peekable();
		let (mut env, mut headers, mut name) = (Vec::new(), Vec::new(), None);
		let pair = |text: Option<String>, by: char| {
			let text = text.ok_or(McpError::Usage)?;
			let (key, value) = text.split_once(by).ok_or(McpError::Usage)?;
			Ok::<_, McpError>((key.trim().to_owned(), value.trim().to_owned()))
		};
		// The options may stand before the name or after it.
		while let Some(word) = words.peek() {
			match word.as_str() {
				"-e" | "--env" => {
					words.next();
					env.push(pair(words.next(), '=')?);
				},
				"-H" | "--header" => {
					words.next();
					headers.push(pair(words.next(), ':')?);
				},
				"--" => {
					words.next();
					break;
				},
				word if word.starts_with('-') => return Err(McpError::Usage),
				_ if name.is_none() => name = words.next(),
				_ => break,
			}
		}
		let name = name.ok_or(McpError::Usage)?;
		let taken = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
		if name.is_empty() || !name.chars().all(taken) {
			return Err(McpError::Name(name));
		}
		let command: Vec<String> = words.collect();
		let run = match command.as_slice() {
			[] => return Err(McpError::Usage),
			[url] if url.starts_with("https://") || url.starts_with("http://") => {
				Run::Url(url.clone())
			},
			_ => Run::Command(command),
		};
		Ok(Self { name, run, env, headers })
	}

	/// What `style` writes for it.
	fn entry(&self, style: Style) -> Value {
		let map = |pairs: &[(String, String)]| -> Value {
			let pairs = pairs.iter().map(|(k, v)| (k.clone(), v.clone().into()));
			Value::Object(pairs.collect())
		};
		let mut entry = Map::new();
		let mut put = |key: &str, value: Value| {
			entry.insert(key.to_owned(), value);
		};
		if style == Style::Vibe {
			put("name", self.name.as_str().into());
		}
		match &self.run {
			Run::Command(command) => {
				match style {
					Style::Claude => put("type", "stdio".into()),
					Style::Copilot | Style::OpenCode => put("type", "local".into()),
					Style::Vibe => put("transport", "stdio".into()),
					Style::Codex | Style::Antigravity => {},
				}
				if style == Style::OpenCode {
					put("command", command.clone().into());
				} else {
					put("command", command[0].as_str().into());
					put("args", command[1..].to_vec().into());
				}
				if !self.env.is_empty() {
					let key = if style == Style::OpenCode {
						"environment"
					} else {
						"env"
					};
					put(key, map(&self.env));
				}
			},
			Run::Url(url) => {
				match style {
					Style::Claude | Style::Copilot => put("type", "http".into()),
					Style::OpenCode => put("type", "remote".into()),
					Style::Vibe => put("transport", "streamable-http".into()),
					Style::Codex | Style::Antigravity => {},
				}
				let key = if style == Style::Antigravity {
					"serverUrl"
				} else {
					"url"
				};
				put(key, url.as_str().into());
				if !self.headers.is_empty() {
					let headers = map(&self.headers);
					match style {
						Style::Codex => put("http_headers", headers),
						Style::Vibe => put("auth", json!({"type": "static", "headers": headers})),
						_ => put("headers", headers),
					}
				}
			},
		}
		if style == Style::Copilot {
			put("tools", json!(["*"]));
		}
		Value::Object(entry)
	}
}

#[cfg(test)]
mod tests {
	use std::ffi::OsString;

	use super::*;

	/// The sources of `agent` with a home and a checkout under `root`.
	fn at(agent: &str, root: &Path) -> Vec<Source> {
		in_folder(agent, root, "")
	}

	/// [`at`] for a session in folder `sub` of the checkout.
	fn in_folder(agent: &str, root: &Path, sub: &str) -> Vec<Source> {
		let (home, repo) = (root.join("home"), root.join("repo"));
		fs::create_dir_all(repo.join(".git")).unwrap();
		fs::create_dir_all(&home).unwrap();
		let var = |key: &str| {
			matches!(key, "HOME" | "USERPROFILE").then(|| OsString::from(home.as_os_str()))
		};
		sources(agent, &repo.join(sub), Env::new(&var))
	}

	fn names(source: &Source) -> Vec<(String, bool)> {
		let servers = source.servers().unwrap();
		servers.into_iter().map(|s| (s.name, s.on)).collect()
	}

	#[test]
	fn a_server_is_added_turned_off_and_on_and_removed_in_every_agents_files() {
		for agent in ["claude", "codex", "copilot", "agy", "opencode", "vibe"] {
			let root = tempfile::tempdir().unwrap();
			let sources = at(agent, &fs::canonicalize(root.path()).unwrap());
			assert!(!sources.is_empty(), "{agent}");
			for source in sources {
				let what = format!("{agent} {:?}", source.scope);
				for text in ["-e KEY=s3cret fs npx -y some-server /work", "web https://a.example/mcp"] {
					source.add(&New::parse(text).unwrap()).unwrap();
				}
				let again = source.add(&New::parse("fs other").unwrap()).unwrap_err();
				assert!(matches!(again, McpError::Taken(_)), "{what}");
				let servers = source.servers().unwrap();
				assert_eq!(servers.len(), 2, "{what}");
				assert_eq!(servers[0].summary(), "npx some-server", "{what}");
				assert_eq!(servers[1].summary(), "https://a.example/mcp", "{what}");
				source.turn(&servers[0], false).unwrap();
				assert_eq!(names(&source), [("fs".into(), false), ("web".into(), true)], "{what}");
				source.turn(&servers[0], true).unwrap();
				assert_eq!(names(&source), [("fs".into(), true), ("web".into(), true)], "{what}");
				source.turn(&servers[0], false).unwrap();
				let off = source.servers().unwrap().remove(0);
				source.remove(&off).unwrap();
				assert_eq!(names(&source), [("web".into(), true)], "{what}");
				source.add(&New::parse("fs other").unwrap()).unwrap();
				assert!(names(&source).contains(&("fs".into(), true)), "{what}");
			}
		}
	}

	#[test]
	fn the_files_are_written_as_the_agents_own_commands_write_them() {
		let root = tempfile::tempdir().unwrap();
		let root = fs::canonicalize(root.path()).unwrap();
		let add = |agent: &str, text: &str| {
			let source = at(agent, &root).remove(0);
			source.add(&New::parse(text).unwrap()).unwrap();
			(config::read(&source.path).unwrap(), fs::read_to_string(&source.path).unwrap())
		};
		let (_, codex) = add("codex", "-e A=b fs npx -y some-server");
		assert_eq!(
			codex,
			"[mcp_servers.fs]\ncommand = \"npx\"\nargs = [\"-y\", \
			 \"some-server\"]\n\n[mcp_servers.fs.env]\nA = \"b\"\n"
		);
		let (agy, _) = add("agy", "web https://a.example/mcp");
		assert_eq!(agy, json!({"mcpServers": {"web": {"serverUrl": "https://a.example/mcp"}}}));
		let (opencode, _) = add("opencode", "-H 'Authorization: Bearer x' web https://a.example/mcp");
		assert_eq!(
			opencode["mcp"]["servers"]["web"],
			json!({
				"type": "remote",
				"url": "https://a.example/mcp",
				"headers": {"Authorization": "Bearer x"},
			})
		);
		add("vibe", "web https://a.example/mcp");
		let (_, vibe) = add("vibe", "fs npx some-server");
		assert_eq!(vibe.matches("[[mcp_servers]]").count(), 2, "{vibe}");
	}

	#[test]
	fn a_number_is_a_name_like_any_other() {
		for agent in ["claude", "codex", "opencode", "vibe"] {
			let root = tempfile::tempdir().unwrap();
			let source = at(agent, root.path()).remove(0);
			for text in ["0 npx a", "1 npx b"] {
				source.add(&New::parse(text).unwrap()).unwrap();
			}
			source.turn(&source.servers().unwrap()[0], false).unwrap();
			assert_eq!(names(&source), [("0".into(), false), ("1".into(), true)], "{agent}");
			source.remove(&source.servers().unwrap()[0]).unwrap();
			assert_eq!(names(&source), [("1".into(), true)], "{agent}");
		}
	}

	#[test]
	fn opencodes_older_format_is_read_and_turned_off_in_its_own_words() {
		let root = tempfile::tempdir().unwrap();
		let source = at("opencode", root.path()).remove(0);
		let old = r#"{"mcp": {"old": {"type": "remote", "url": "https://u:p@a.example/x?key=1"}}}"#;
		config::set(&source.path, &["x"], Some(&json!(1))).unwrap();
		fs::write(&source.path, old).unwrap();
		let server = source.servers().unwrap().remove(0);
		assert_eq!(server.summary(), "https://a.example/x");
		source.turn(&server, false).unwrap();
		assert_eq!(config::read(&source.path).unwrap()["mcp"]["old"]["enabled"], false);
		assert_eq!(names(&source), [("old".into(), false)]);
	}

	#[test]
	fn a_shared_server_claude_code_was_told_to_refuse_anywhere_is_off() {
		let root = tempfile::tempdir().unwrap();
		let cwd = root.path().join("repo/sub");
		let shared = || {
			let mut sources = in_folder("claude", root.path(), "sub").into_iter();
			let found = sources.find(|source| source.scope == Scope::Project);
			found.unwrap()
		};
		shared().add(&New::parse("docs npx b").unwrap()).unwrap();
		// Where an older version kept the user's own.
		let refuse = ["disabledMcpjsonServers"];
		config::push(&cwd.join(".claude/settings.local.json"), &refuse, &json!("docs")).unwrap();
		let source = shared();
		assert_eq!(names(&source), [("docs".into(), false)]);
		source.turn(&source.servers().unwrap()[0], true).unwrap();
		assert_eq!(names(&source), [("docs".into(), true)]);
		// What a file of all who work here says is not undone in passing.
		let theirs = cwd.join(".claude/settings.json");
		config::push(&theirs, &refuse, &json!("docs")).unwrap();
		let docs = source.servers().unwrap().remove(0);
		assert!(!docs.on);
		let refused = source.turn(&docs, true).unwrap_err();
		assert!(matches!(refused, McpError::Elsewhere(path) if path == theirs));
		source.remove(&docs).unwrap();
		assert_eq!(config::read(&theirs).unwrap()["disabledMcpjsonServers"], json!(["docs"]));
	}

	#[test]
	fn a_server_of_a_list_is_found_again_after_the_file_changed() {
		let root = tempfile::tempdir().unwrap();
		let source = at("vibe", root.path()).remove(0);
		for text in ["old npx a", "docs npx b", "tickets npx c"] {
			source.add(&New::parse(text).unwrap()).unwrap();
		}
		let shown = source.servers().unwrap();
		source.remove(&shown[0]).unwrap();
		source.turn(&shown[1], false).unwrap();
		assert_eq!(names(&source), [("docs".into(), false), ("tickets".into(), true)]);
		source.remove(&shown[1]).unwrap();
		source.remove(&shown[1]).unwrap();
		assert_eq!(names(&source), [("tickets".into(), true)]);
	}

	#[test]
	fn what_no_agent_takes_is_refused() {
		for text in ["", "fs", "-e A fs npx", "--what fs npx", "fs 'npx"] {
			assert!(matches!(New::parse(text), Err(McpError::Usage)), "{text}");
		}
		assert!(matches!(New::parse("a.b npx"), Err(McpError::Name(_))));
		let new = New::parse(r#"fs -- npx --flag "two words""#).unwrap();
		assert_eq!(new.run, Run::Command(vec!["npx".into(), "--flag".into(), "two words".into()]));
	}
}
