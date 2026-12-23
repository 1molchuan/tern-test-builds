//! The pane a chat runs in, for what its agent starts there.
//!
//! `tern agents` learns from a few environment variables which pane, daemon
//! and settings are its own. An agent need not pass them on: Codex gives the
//! MCP servers it starts a few variables of its own choosing, and the
//! commands it runs what its `shell_environment_policy` leaves. The chat
//! hands them over by the ways each has for that, to Tern's own server alone
//! and to the commands of the agent the user gave the pane.

use std::{
	ffi::OsStr,
	path::{Path, PathBuf},
};

use serde_json::{Map, Value};
use stencil_acp::acp;
use tern_acpchat::Forward;

use crate::{
	daemon::{
		self,
		identity::{PANE_ENV, PANE_SOCKET_ENV, WINDOW_KEY_ENV},
	},
	settings,
};

/// What tells a Tern command which pane, daemon and settings are its own.
const VARS: [&str; 6] = [
	"TERN_EXE",
	PANE_ENV,
	PANE_SOCKET_ENV,
	WINDOW_KEY_ENV,
	daemon::SOCKET_ENV,
	settings::CONFIG_DIR_ENV,
];

/// The program of `server` when it is this Tern's own `tern agents mcp`,
/// told by what `path` and `cwd` make of its command, one of `own`, and by
/// its arguments; its name says nothing.
fn own_mcp(
	server: &acp::McpServerStdio,
	path: &OsStr,
	cwd: Option<&Path>,
	own: &[PathBuf],
) -> Option<String> {
	if !matches!(&server.args[..], [verb, mcp, ..] if verb == "agents" && mcp == "mcp") {
		return None;
	}
	let program = stencil_os::path::which(server.command.to_str()?, path, cwd)?;
	let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
	let found = real(&program);
	own.iter()
		.any(|own| same_program(&found, &real(own), cfg!(windows)))
		.then(|| program.to_str().map(str::to_owned))?
}

/// Whether `a` and `b` are one program: on Windows Tern's console launcher
/// (`tern.com`) beside its `tern.exe` is ([`crate::exe`]).
fn same_program(a: &Path, b: &Path, windows: bool) -> bool {
	if !windows {
		return a == b;
	}
	let stem = |path: &Path| {
		let text = path.to_string_lossy().to_lowercase();
		[".exe", ".com"]
			.iter()
			.find_map(|ext| text.strip_suffix(ext).map(str::to_owned))
	};
	a == b || stem(a).is_some_and(|a| Some(a) == stem(b))
}

/// The [`VARS`] that `var` has a value for; none outside a pane.
pub(super) fn vars(var: &dyn Fn(&str) -> Option<String>) -> Vec<(&'static str, String)> {
	let found: Vec<_> = VARS
		.iter()
		.filter_map(|&name| Some((name, var(name).filter(|value| !value.is_empty())?)))
		.collect();
	let has = |name| found.iter().any(|(found, _)| *found == name);
	if has(PANE_ENV) && has(PANE_SOCKET_ENV) {
		found
	} else {
		Vec::new()
	}
}

/// Whether `a` and `b` name one environment variable.
fn same_var(a: &str, b: &str) -> bool {
	a == b || (cfg!(windows) && a.eq_ignore_ascii_case(b))
}

/// Gives `vars` to those of `servers` that are this Tern's own `tern agents
/// mcp`. Nobody else's server is told the pane.
pub(super) fn lend_servers(servers: &mut [acp::McpServer], vars: &[(&'static str, String)]) {
	let path = std::env::var_os("PATH").unwrap_or_default();
	let cwd = std::env::current_dir().ok();
	let own: Vec<PathBuf> = std::env::current_exe()
		.ok()
		.into_iter()
		.chain(crate::exe().map(PathBuf::from))
		.collect();
	for server in servers {
		if let acp::McpServer::Stdio(server) = server
			&& let Some(program) = own_mcp(server, &path, cwd.as_deref(), &own)
		{
			lend_server(server, program, vars);
		}
	}
}

/// Gives `server`, this Tern's own, those of `vars` the user did not write
/// there. It runs `program`, its command as found, so that nothing else that
/// goes by the name gets them.
fn lend_server(server: &mut acp::McpServerStdio, program: String, vars: &[(&'static str, String)]) {
	server.command = program.into();
	for (name, value) in vars {
		if !server.env.iter().any(|v| same_var(&v.name, name)) {
			server.env.push(acp::EnvVariable::new(*name, value.clone()));
		}
	}
}

/// The variable `codex-acp` reads its `-c` overrides from, as a JSON object:
/// each session it starts, resumes or forks gets them.
const CODEX_CONFIG: &str = "CODEX_CONFIG";

/// Codex's table of what to filter from the environment of its commands,
/// and in it that of what to set after filtering.
const POLICY: &str = "shell_environment_policy";
const SET: &str = "set";

/// Has Codex set the pane's variables for the commands it runs, whatever its
/// policy filters out. What the user's own configuration sets stays theirs.
pub(super) fn lend_codex(forward: &mut Forward, cwd: &Path) {
	let var = |key: &str| std::env::var(key).ok();
	let vars = vars(&var);
	if !vars.is_empty() {
		set_for_codex(forward, &vars, var(CODEX_CONFIG), &codex_files(cwd));
	}
}

/// The configuration files Codex reads for a session in `cwd`: the
/// machine's, the user's, and those of the folder and the ones around it.
fn codex_files(cwd: &Path) -> Vec<toml::Table> {
	let home = std::env::var_os("CODEX_HOME")
		.filter(|home| !home.is_empty())
		.map(PathBuf::from)
		.or_else(|| Some(std::env::home_dir()?.join(".codex")));
	let mut files: Vec<PathBuf> = home
		.into_iter()
		.chain(cwd.ancestors().map(|dir| dir.join(".codex")))
		.collect();
	if cfg!(unix) {
		files.push("/etc/codex".into());
	}
	files
		.into_iter()
		.filter_map(|dir| std::fs::read_to_string(dir.join("config.toml")).ok())
		.filter_map(|text| toml::from_str(&text).ok())
		.collect()
}

/// Adds `vars` to what `forward`, or else `inherited`, the pane's own
/// [`CODEX_CONFIG`], overrides, but for those set there or in `files`.
fn set_for_codex(
	forward: &mut Forward,
	vars: &[(&'static str, String)],
	inherited: Option<String>,
	files: &[toml::Table],
) {
	let given = forward
		.env
		.iter()
		.rposition(|(name, _)| name == CODEX_CONFIG);
	let text = given
		.map(|at| forward.env[at].1.clone())
		.or_else(|| inherited.filter(|text| !text.trim().is_empty()));
	let mut config: Map<String, Value> = match text.as_deref().map(serde_json::from_str) {
		None => Map::new(),
		Some(Ok(config)) => config,
		// The adapter says what is wrong with it.
		Some(Err(_)) => return,
	};
	let path = format!("{POLICY}.{SET}");
	// A table given whole replaces that of the files; one key does not.
	let whole = config.get(POLICY).is_some_and(Value::is_object)
		|| config.get(&path).is_some_and(Value::is_object);
	let filed = |name: &str| {
		!whole
			&& files
				.iter()
				.filter_map(|file| file.get(POLICY)?.get(SET)?.as_table())
				.any(|set| set.keys().any(|key| same_var(key, name)))
	};
	let overridden = |config: &Map<String, Value>, name: &str| {
		let tables = [
			config.get(&path).and_then(Value::as_object),
			config
				.get(POLICY)
				.and_then(|policy| policy.get(SET)?.as_object()),
		];
		tables
			.into_iter()
			.flatten()
			.any(|set| set.keys().any(|key| same_var(key, name)))
			|| config.keys().any(|key| {
				key.strip_prefix(path.as_str())
					.and_then(|key| key.strip_prefix('.'))
					.is_some_and(|key| same_var(key, name))
			})
	};
	let mut added = false;
	for (name, value) in vars {
		if filed(name) || overridden(&config, name) {
			continue;
		}
		added = true;
		let value = Value::String(value.clone());
		// Codex applies the overrides in no order it promises: a key beside
		// the table that holds it could be lost under it.
		let table = if config.get(&path).is_some_and(Value::is_object) {
			config.get_mut(&path).and_then(Value::as_object_mut)
		} else {
			config
				.get_mut(POLICY)
				.and_then(Value::as_object_mut)
				.and_then(|policy| {
					policy
						.entry(SET)
						.or_insert_with(|| Value::Object(Map::new()))
						.as_object_mut()
				})
		};
		match table {
			Some(table) => table.insert((*name).to_owned(), value),
			None => config.insert(format!("{path}.{name}"), value),
		};
	}
	if !added {
		return;
	}
	let text = Value::Object(config).to_string();
	match given {
		Some(at) => forward.env[at].1 = text,
		None => forward.env.push((CODEX_CONFIG.to_owned(), text)),
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn only_terns_own_mcp_server_is_told_the_pane() {
		let exe = std::env::current_exe().unwrap();
		let (dir, name) = (exe.parent().unwrap(), exe.file_name().unwrap());
		let own = [exe.clone()];
		let server = |command: &str, args: &[&str]| {
			acp::McpServerStdio::new("tern", command)
				.args(args.iter().map(|a| (*a).to_owned()).collect())
		};
		let found = |server: &acp::McpServerStdio| {
			own_mcp(server, dir.as_os_str(), Some(Path::new("/")), &own)
		};
		let (exe, name) = (exe.to_str().unwrap(), name.to_str().unwrap());
		let mcp = ["agents", "mcp"];
		assert_eq!(found(&server(exe, &mcp)).as_deref(), Some(exe));
		assert_eq!(found(&server(exe, &["agents", "mcp", "--window", "2"])).as_deref(), Some(exe));
		// By its name alone, found where the pane's PATH has it: that is what
		// runs then.
		assert_eq!(found(&server(name, &mcp)).as_deref(), Some(exe));
		// Another program, whatever it is called or given; another command.
		assert_eq!(found(&server("/no/such/tern", &mcp)), None);
		for args in [&["agents"][..], &["mcp", "agents"], &["agents", "hosts"], &[]] {
			assert_eq!(found(&server(exe, args)), None, "{args:?}");
		}
		#[cfg(unix)]
		{
			let other = tempfile::tempdir().unwrap();
			let fake = other.path().join(name);
			std::fs::copy("/bin/sh", &fake).unwrap();
			assert_eq!(found(&server(fake.to_str().unwrap(), &mcp)), None);
			// A link to it is it.
			let link = other.path().join("linked");
			std::os::unix::fs::symlink(exe, &link).unwrap();
			assert!(found(&server(link.to_str().unwrap(), &mcp)).is_some());
		}
	}

	#[test]
	fn windows_runs_tern_by_either_of_its_programs() {
		let same = |a: &str, b: &str, windows| same_program(Path::new(a), Path::new(b), windows);
		assert!(same("C:/Tern/tern.com", "C:/Tern/tern.exe", true));
		assert!(same("c:/tern/TERN.EXE", "C:/Tern/tern.com", true));
		assert!(!same("C:/Other/tern.exe", "C:/Tern/tern.exe", true));
		assert!(!same("C:/Tern/tern.cmd", "C:/Tern/tern.exe", true));
		assert!(!same("/opt/tern.com", "/opt/tern.exe", false));
	}

	#[test]
	fn the_pane_lent_leaves_what_the_user_wrote_and_nothing_empty() {
		let var = |key: &str| match key {
			"TERN_EXE" => Some(String::from("/opt/tern")),
			"TERN_PANE" => Some(String::from("7")),
			"TERN_PANE_SOCKET" => Some(String::from("/run/tern.sock")),
			"TERN_WINDOW_KEY" => Some(String::new()),
			"HOME" => Some(String::from("/root")),
			_ => None,
		};
		let mut server = acp::McpServerStdio::new("mine", "tern")
			.env(vec![acp::EnvVariable::new("TERN_PANE", "9"), acp::EnvVariable::new("KEY", "v")]);
		lend_server(&mut server, "/opt/tern".into(), &vars(&var));
		assert_eq!(server.command, PathBuf::from("/opt/tern"));
		let env: Vec<_> = server
			.env
			.iter()
			.map(|v| (v.name.as_str(), v.value.as_str()))
			.collect();
		assert_eq!(env, [
			("TERN_PANE", "9"),
			("KEY", "v"),
			("TERN_EXE", "/opt/tern"),
			("TERN_PANE_SOCKET", "/run/tern.sock"),
		]);
	}

	fn pane(key: &str) -> Option<String> {
		Some(match key {
			"TERN_EXE" => r"C:\Program Files\Tern\tern.com".into(),
			"TERN_PANE" => "7".into(),
			"TERN_PANE_SOCKET" => r"\\.\pipe\tern".into(),
			"TERN_WINDOW_KEY" => "2".into(),
			"TERN_DAEMON_SOCKET" => r"\\.\pipe\own".into(),
			"TERN_CONFIG_DIR" => r#"D:\a "b"\配置"#.into(),
			_ => return None,
		})
	}

	/// What Codex is told on top of `given`, with `files` as its own.
	fn told(given: Option<Value>, files: &[&str]) -> Value {
		let mut forward = Forward::default();
		if let Some(given) = given {
			forward.env.push((CODEX_CONFIG.into(), given.to_string()));
		}
		let files: Vec<toml::Table> = files.iter().map(|f| toml::from_str(f).unwrap()).collect();
		set_for_codex(&mut forward, &vars(&pane), None, &files);
		let [(name, text)] = &forward.env[..] else {
			panic!("one variable: {:?}", forward.env);
		};
		assert_eq!(name, CODEX_CONFIG);
		serde_json::from_str(text).unwrap()
	}

	#[test]
	fn codex_sets_every_variable_of_the_pane_as_it_is() {
		let told = told(None, &["[shell_environment_policy]\ninherit = \"core\""]);
		assert_eq!(
			told,
			json!({
				"shell_environment_policy.set.TERN_EXE": r"C:\Program Files\Tern\tern.com",
				"shell_environment_policy.set.TERN_PANE": "7",
				"shell_environment_policy.set.TERN_PANE_SOCKET": r"\\.\pipe\tern",
				"shell_environment_policy.set.TERN_WINDOW_KEY": "2",
				"shell_environment_policy.set.TERN_DAEMON_SOCKET": r"\\.\pipe\own",
				"shell_environment_policy.set.TERN_CONFIG_DIR": r#"D:\a "b"\配置"#,
			})
		);
	}

	#[test]
	fn what_the_user_sets_for_codex_stays_theirs() {
		let key = |name: &str| format!("shell_environment_policy.set.{name}");
		let other = "[shell_environment_policy.set]\nMINE = \"x\"";
		let own = "[shell_environment_policy]\nset = { TERN_EXE = \"/mine\" }";
		let filed = told(None, &[other, own]);
		assert!(filed.get(key("TERN_EXE")).is_none(), "{filed}");
		assert_eq!(filed[key("TERN_PANE")], "7");

		// Given as an override, by its key or in a table, which then takes the
		// rest too.
		let given = told(Some(json!({"model": "m", key("TERN_PANE"): "9"})), &[]);
		assert_eq!((&given[key("TERN_PANE")], &given["model"]), (&json!("9"), &json!("m")));
		assert_eq!(given[key("TERN_WINDOW_KEY")], "2");
		let policy = json!({"shell_environment_policy": {
			"inherit": "none", "set": {"TERN_PANE": "9", "MINE": "x"}
		}});
		let given = told(Some(policy), &[own]);
		assert_eq!(given.as_object().unwrap().len(), 1, "{given}");
		let policy = &given["shell_environment_policy"];
		assert_eq!(policy["inherit"], "none");
		assert_eq!((&policy["set"]["TERN_PANE"], &policy["set"]["MINE"]), (&json!("9"), &json!("x")));
		assert_eq!(policy["set"]["TERN_WINDOW_KEY"], "2");
		assert!(policy["set"]["TERN_EXE"].is_string(), "the file's table is gone under this one");
		let given = told(Some(json!({"shell_environment_policy.set": {"MINE": "x"}})), &[]);
		assert_eq!(given.as_object().unwrap().len(), 1, "{given}");
		assert_eq!(given["shell_environment_policy.set"]["TERN_PANE"], "7");
	}

	#[test]
	fn codex_is_told_nothing_outside_a_pane_nor_over_a_config_that_does_not_read() {
		for missing in ["TERN_PANE", "TERN_PANE_SOCKET"] {
			let var = |key: &str| if key == missing { None } else { pane(key) };
			assert!(vars(&var).is_empty());
			let empty = |key: &str| {
				if key == missing {
					Some(String::new())
				} else {
					pane(key)
				}
			};
			assert!(vars(&empty).is_empty());
		}
		let mut forward = Forward::default();
		set_for_codex(&mut forward, &vars(&pane), Some("{oops".into()), &[]);
		assert!(forward.env.is_empty());
		// The pane's own overrides go along with ours.
		set_for_codex(&mut forward, &vars(&pane), Some(r#"{"model":"m"}"#.into()), &[]);
		let config: Value = serde_json::from_str(&forward.env[0].1).unwrap();
		assert_eq!(config["model"], "m");
		assert_eq!(config["shell_environment_policy.set.TERN_PANE"], "7");
	}
}
