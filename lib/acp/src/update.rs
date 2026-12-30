//! Updating the built-in agents' own CLIs, each with the updater it came
//! with.
//!
//! An agent that speaks ACP to Tern never shows its own interface, where it
//! would look for updates itself. [`run`] has it do so, or the package
//! manager it was installed with. Once a day a chat may do that unasked
//! ([`due`]), unless the user turned the agent's own updates off
//! ([`opted_out`]) or a package manager holds it ([`Updater::unasked`]).

use std::{
	ffi::OsStr,
	fs::{self, File, TryLockError},
	io,
	path::{Path, PathBuf},
	process::Command,
	time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde_json::Value;
use stencil_os::{
	bounded::{self, Bounded},
	path::which,
	user::Env,
};

use crate::{
	Dirs,
	catalog::{Agent, Source},
	config,
	news::{self, Version},
	registry,
};

/// How long after an update was looked for the next is due.
const EVERY: Duration = Duration::from_hours(24);

/// How long an updater may take: it downloads the whole agent.
const TIMEOUT: Duration = Duration::from_mins(15);

/// The most an updater may print.
const OUTPUT_LIMIT: usize = 4 << 20;

/// What updates an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updater {
	/// The program.
	program:      PathBuf,
	/// Its arguments.
	args:         Vec<String>,
	/// The package manager that installed the agent, when that updates it.
	pub packages: Option<&'static str>,
}

/// Why an agent wasn't updated.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
	/// Nothing here can update it.
	#[error("{}", stencil_i18n::tr!("update.unsupported", name = _0.as_str()))]
	Unsupported(String),
	/// Another chat is at it.
	#[error("{}", stencil_i18n::tr!("update.busy"))]
	Busy,
	/// The updater failed, and what it said.
	#[error("{0}")]
	Failed(String),
	/// A file operation failed.
	#[error("{0}")]
	Io(#[from] io::Error),
}

/// The versions before and after an update, where the agent tells them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updated {
	/// The version before.
	pub from: Option<Version>,
	/// The version now.
	pub to:   Option<Version>,
}

impl Updated {
	/// The new version, when there is one.
	pub fn version(&self) -> Option<&Version> {
		self
			.to
			.as_ref()
			.filter(|to| Some(*to) != self.from.as_ref())
	}
}

/// The Homebrew formula or cask the program at `cli` belongs to, and whether
/// it is a cask.
fn homebrew(cli: &Path) -> Option<(String, bool)> {
	let mut parts = cli.components().map(|part| part.as_os_str());
	let cask = loop {
		match parts.next()?.to_str() {
			Some("Cellar") => break false,
			Some("Caskroom") => break true,
			_ => {},
		}
	};
	Some((parts.next()?.to_str()?.to_owned(), cask))
}

/// What updates `agent`, looked up on `path`; `None` when nothing does.
pub fn updater(agent: &Agent, path: &OsStr) -> Option<Updater> {
	if agent.source != Source::BuiltIn {
		return None;
	}
	let cli = agent.cli_path.as_deref()?;
	let real = fs::canonicalize(cli).unwrap_or_else(|_| cli.to_owned());
	let updater = |program: PathBuf, args: &[&str], packages| Updater {
		program,
		args: args.iter().map(|&arg| arg.to_owned()).collect(),
		packages,
	};
	if let Some((name, cask)) = homebrew(&real) {
		let kind = if cask { "--cask" } else { "--formula" };
		let brew = which("brew", path, None)?;
		return Some(updater(brew, &["upgrade", kind, &name], Some("Homebrew")));
	}
	let command = match agent.id.as_str() {
		"claude" | "codex" | "copilot" | "agy" => "update",
		"opencode" => "upgrade",
		// It has no command of its own; its interface runs this.
		"vibe" => {
			let uv = real
				.components()
				.any(|part| part.as_os_str() == "mistral-vibe");
			let program = which("uv", path, None).filter(|_| uv)?;
			return Some(updater(program, &["tool", "upgrade", "mistral-vibe"], None));
		},
		_ => return None,
	};
	Some(updater(cli.to_owned(), &[command], None))
}

impl Updater {
	/// Whether it may run without the user asking: a package manager's
	/// packages are the user's to upgrade.
	pub const fn unasked(&self) -> bool {
		self.packages.is_none()
	}
}

/// The switch with which the user turned agent `id`'s own updates off, in
/// `env` or in its configuration, whose files hold `settings`.
pub fn opted_out(id: &str, settings: &[Value], env: Env<'_>) -> Option<&'static str> {
	let on = |value: &str| !matches!(value.trim(), "" | "0" | "false" | "no" | "off");
	let var = |name: &str| env.var(name).and_then(|value| value.into_string().ok());
	let set = |key: &[&str], off: &[Value]| {
		settings
			.iter()
			.rev()
			.find_map(|values| config::get(values, key))
			.is_some_and(|value| off.contains(value))
	};
	match id {
		"claude" => {
			["DISABLE_AUTOUPDATER", "DISABLE_UPDATES", "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC"]
				.into_iter()
				.find(|name| {
					var(name).is_some_and(|value| on(&value))
						|| settings
							.iter()
							.filter_map(|values| config::get(values, &["env", name]))
							.any(|value| value.as_str().map_or_else(|| *value != false, on))
				})
		},
		"codex" => set(&["check_for_update_on_startup"], &[false.into()])
			.then_some("check_for_update_on_startup"),
		"copilot" if var("COPILOT_AUTO_UPDATE").is_some_and(|value| !on(&value)) => {
			Some("COPILOT_AUTO_UPDATE")
		},
		"copilot" => set(&["autoUpdate"], &[false.into()]).then_some("autoUpdate"),
		"agy" => var("AGY_CLI_DISABLE_AUTO_UPDATE")
			.is_some_and(|value| on(&value))
			.then_some("AGY_CLI_DISABLE_AUTO_UPDATE"),
		"opencode" if var("OPENCODE_DISABLE_AUTOUPDATE").is_some_and(|value| on(&value)) => {
			Some("OPENCODE_DISABLE_AUTOUPDATE")
		},
		"opencode" if set(&["update"], &["disable".into(), "notify".into()]) => Some("update"),
		"opencode" => set(&["autoupdate"], &[false.into(), "notify".into()]).then_some("autoupdate"),
		"vibe" => set(&["enable_update_checks"], &[false.into()]).then_some("enable_update_checks"),
		_ => None,
	}
}

/// Where the last look for an update of agent `id` is kept.
fn stamp(dirs: &Dirs, id: &str) -> PathBuf {
	dirs.cache.join("updates").join(id)
}

/// Whether nobody looked for an update of agent `id` for a day.
pub fn due(id: &str, dirs: &Dirs) -> bool {
	let last = fs::read_to_string(stamp(dirs, id))
		.ok()
		.and_then(|text| text.trim().parse().ok())
		.map(Duration::from_secs);
	let now = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.unwrap_or_default();
	last.is_none_or(|last| now.abs_diff(last) >= EVERY)
}

/// Updates `agent`'s CLI with `updater`, which runs under `path`. Blocks
/// until it is done; one chat at a time does it.
///
/// # Errors
///
/// Another chat is at it, or the updater failed.
pub fn run(
	agent: &Agent,
	updater: &Updater,
	dirs: &Dirs,
	path: &OsStr,
) -> Result<Updated, UpdateError> {
	let stamp = stamp(dirs, &agent.id);
	if let Some(dir) = stamp.parent() {
		fs::create_dir_all(dir)?;
	}
	let lock = File::options()
		.create(true)
		.truncate(false)
		.write(true)
		.open(stamp.with_added_extension("lock"))?;
	lock.try_lock().map_err(|error| match error {
		TryLockError::WouldBlock => UpdateError::Busy,
		TryLockError::Error(error) => error.into(),
	})?;
	let now = SystemTime::now()
		.duration_since(UNIX_EPOCH)
		.unwrap_or_default();
	// A failure is as much a look as a success: the next is a day away.
	registry::write_atomic(&stamp, now.as_secs().to_string().as_bytes())?;
	let _span = tracing::info_span!("agent_update", id = %agent.id).entered();
	let from = news::installed(agent, "");
	let mut command = Command::new(&updater.program);
	command
		.args(&updater.args)
		.env("PATH", path)
		// Not a project's folder, whose settings are not the user's.
		.current_dir(&dirs.cache)
		.env_remove("OSC7577_TOKEN");
	stencil_os::console::windowless(&mut command);
	bounded::output(command, None, Instant::now() + TIMEOUT, OUTPUT_LIMIT).map_err(|error| {
		match error {
			Bounded::NotFound => UpdateError::Unsupported(agent.name.clone()),
			Bounded::Failed(error) => UpdateError::Failed(error),
		}
	})?;
	let updated = Updated { from, to: news::installed(agent, "") };
	let shown = |version: &Option<Version>| version.as_ref().map(ToString::to_string);
	tracing::info!(from = shown(&updated.from), to = shown(&updated.to), "agent updated");
	Ok(updated)
}

#[cfg(test)]
mod tests {
	use std::ffi::OsString;

	use serde_json::json;

	use super::*;
	use crate::catalog::{self, Inputs};

	fn dirs(root: &Path) -> Dirs {
		Dirs { agents: root.join("agents"), cache: root.join("cache") }
	}

	#[test]
	fn homebrews_packages_are_named_from_where_they_are() {
		let cask = Path::new("/opt/homebrew/Caskroom/antigravity-cli/1.6.4/antigravity");
		assert_eq!(homebrew(cask), Some(("antigravity-cli".into(), true)));
		let formula = Path::new("/home/linuxbrew/.linuxbrew/Cellar/mistral-vibe/2.1/bin/vibe-acp");
		assert_eq!(homebrew(formula), Some(("mistral-vibe".into(), false)));
		assert_eq!(homebrew(Path::new("/home/me/.local/bin/claude")), None);
	}

	#[test]
	fn each_agents_own_switch_turns_its_updates_off() {
		let none = |_: &str| None::<OsString>;
		let out = |id, settings: Value| opted_out(id, &[settings], Env::new(&none));
		for (id, settings, switch) in [
			("claude", json!({"env": {"DISABLE_AUTOUPDATER": "1"}}), "DISABLE_AUTOUPDATER"),
			("codex", json!({"check_for_update_on_startup": false}), "check_for_update_on_startup"),
			("copilot", json!({"autoUpdate": false}), "autoUpdate"),
			("opencode", json!({"update": "notify"}), "update"),
			("opencode", json!({"autoupdate": false}), "autoupdate"),
			("vibe", json!({"enable_update_checks": false}), "enable_update_checks"),
		] {
			assert_eq!(out(id, settings), Some(switch));
			assert_eq!(out(id, json!({})), None);
		}
		assert_eq!(out("claude", json!({"env": {"DISABLE_AUTOUPDATER": "0"}})), None);
		assert_eq!(out("opencode", json!({"update": "auto"})), None);
		let var = |key: &str| (key == "AGY_CLI_DISABLE_AUTO_UPDATE").then(|| "true".into());
		assert_eq!(opted_out("agy", &[], Env::new(&var)), Some("AGY_CLI_DISABLE_AUTO_UPDATE"));
		// The more specific file wins.
		let files = [json!({"autoUpdate": false}), json!({"autoUpdate": true})];
		assert_eq!(opted_out("copilot", &files, Env::new(&none)), None);
	}

	#[cfg(unix)]
	#[test]
	fn an_agent_updates_itself_once_a_day() {
		use std::os::unix::fs::PermissionsExt as _;
		let root = tempfile::tempdir().unwrap();
		let (bin, dirs) = (root.path().join("bin"), dirs(root.path()));
		fs::create_dir(&bin).unwrap();
		let cli = bin.join("codex");
		let version = root.path().join("version");
		fs::write(&version, "1.0.0").unwrap();
		let script = format!(
			"#!/bin/sh\nif [ \"$1\" = update ]; then printf 1.1.0 > '{0}'\nelse echo codex-cli \
			 $(/bin/cat '{0}'); fi\n",
			version.display()
		);
		fs::write(&cli, script).unwrap();
		fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
		let path = bin.into_os_string();
		let agent = catalog::detect(&Inputs {
			path:     &path,
			dirs:     &dirs,
			registry: None,
			custom:   &[],
		})
		.into_iter()
		.find(|agent| agent.id == "codex")
		.unwrap();
		let updater = updater(&agent, &path).unwrap();
		assert!(updater.unasked());
		assert!(due("codex", &dirs));
		let updated = run(&agent, &updater, &dirs, &path).unwrap();
		assert_eq!(updated.version().map(ToString::to_string).as_deref(), Some("1.1.0"));
		assert!(!due("codex", &dirs));
		assert_eq!(run(&agent, &updater, &dirs, &path).unwrap().version(), None);
		fs::write(&cli, "#!/bin/sh\n[ \"$1\" = update ] && echo no network >&2 && exit 1\n").unwrap();
		let error = run(&agent, &updater, &dirs, &path).unwrap_err();
		assert!(error.to_string().contains("no network"), "{error}");
	}
}
