//! omp, the oh-my-pi coding agent's command line, as Tern's own programs
//! run it: the command (Tern's when it manages omp, [`crate::managed`],
//! else the user's), its version and the worktrees it opens tabs in.

pub(crate) mod worktree;

#[cfg(desktop)]
use std::path::{Path, PathBuf};

use crate::managed::{OMP, Root};

/// What omp that Tern starts for an agent hears of Tern, its
/// `--append-system-prompt`: it runs inside Tern, which the `tern` command
/// line drives and documents. Carly has a system prompt of her own.
pub const SYSTEM_NOTE: &str =
	"You are running inside Tern, a terminal multiplexer. The `tern` command controls it from your \
	 shell: `tern --help` lists its commands, `tern COMMAND --help` explains one (`tern ls` lists \
	 sessions, tabs and blocks; `tern split BLOCK right -- COMMAND` opens a block beside one; \
	 `tern open FILE` shows a file in a block; `tern review --base main` opens a branch review \
	 against a base in its own tab; `tern run`, `tern send` and `tern capture` type into and read \
	 other blocks). `tern docs search QUERY` searches Tern's documentation and `tern docs PAGE` \
	 prints a page of it.";

/// Environment variable naming omp's configuration overlays: a path list,
/// later files winning. omp does not start when one is missing.
#[cfg(desktop)]
const CONFIG_FILES_ENV: &str = "PI_CONFIG_FILES";

/// The setting [`history_var`] changes, as omp's `config.yml` spells it.
#[cfg(desktop)]
const COLLAPSE_COMPACTED: &str = "collapseCompacted";

/// The overlay [`history_var`] names.
#[cfg(desktop)]
const HISTORY_OVERLAY: &str = "display:\n  collapseCompacted: false\n";

/// The variable that has omp keep what a chat said before a compaction.
///
/// omp drops it from the transcript unless told otherwise, as a terminal
/// would have to draw it all; a window draws only the blocks in sight. The
/// user's word counts for more: their overlays come after Tern's, and a
/// `config.yml` that names the setting leaves it alone. `env` is the pane's
/// variables over `base` (`None`: this process's).
#[cfg(desktop)]
pub fn history_var(
	env: &[(String, String)],
	base: Option<&[(String, String)]>,
) -> Option<(String, String)> {
	let find = |vars: &[(String, String)], key: &str| {
		let found = vars.iter().rev().find(|(name, _)| name == key);
		found.map(|(_, value)| value.clone())
	};
	let set = |key: &str| {
		find(env, key)
			.or_else(|| match base {
				Some(base) => find(base, key),
				None => std::env::var(key).ok(),
			})
			.filter(|value| !value.is_empty())
	};
	let agent = set("PI_CODING_AGENT_DIR").map_or_else(
		|| {
			let root = set("PI_CONFIG_DIR").unwrap_or_else(|| String::from(".omp"));
			crate::session::home_dir().join(root).join("agent")
		},
		PathBuf::from,
	);
	if std::fs::read_to_string(agent.join("config.yml"))
		.is_ok_and(|config| config.contains(COLLAPSE_COMPACTED))
	{
		return None;
	}
	let files = with_overlay(&history_overlay()?, set(CONFIG_FILES_ENV).as_deref())?;
	Some((String::from(CONFIG_FILES_ENV), files))
}

/// The path list `given` with `own` first, once.
#[cfg(desktop)]
fn with_overlay(own: &Path, given: Option<&str>) -> Option<String> {
	let theirs = given
		.map_or_default(|given| std::env::split_paths(given).collect::<Vec<_>>())
		.into_iter()
		.filter(|path| !path.as_os_str().is_empty() && path != own);
	std::env::join_paths(std::iter::once(own.to_path_buf()).chain(theirs))
		.ok()?
		.into_string()
		.ok()
}

/// Tern's overlay for omp, written unless it is there; `None` when it cannot
/// be.
#[cfg(desktop)]
fn history_overlay() -> Option<PathBuf> {
	let dir = crate::daemon::state_dir()?;
	let path = dir.join("omp-history.yml");
	if std::fs::read(&path).is_ok_and(|now| now == HISTORY_OVERLAY.as_bytes()) {
		return Some(path);
	}
	match std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, HISTORY_OVERLAY)) {
		Ok(()) => Some(path),
		Err(error) => {
			tracing::warn!(path = %path.display(), %error, "cannot write omp's overlay");
			None
		},
	}
}

#[cfg(all(test, desktop))]
mod tests {
	use super::*;

	#[test]
	fn the_users_overlays_come_after_terns_and_a_nested_tern_adds_none() {
		let own = Path::new("/state/omp-history.yml");
		let list = |paths: &[&str]| {
			let joined = std::env::join_paths(paths).unwrap();
			joined.into_string().unwrap()
		};
		assert_eq!(with_overlay(own, None).as_deref(), Some("/state/omp-history.yml"));
		let theirs = list(&["/home/a.yml", "/home/b.yml"]);
		let ours = list(&["/state/omp-history.yml", "/home/a.yml", "/home/b.yml"]);
		assert_eq!(with_overlay(own, Some(&theirs)), Some(ours.clone()));
		assert_eq!(with_overlay(own, Some(&ours)), Some(ours));
	}

	#[test]
	fn a_config_that_names_the_setting_is_left_alone() {
		let agent = tempfile::tempdir().unwrap();
		let env =
			[(String::from("PI_CODING_AGENT_DIR"), agent.path().to_string_lossy().into_owned())];
		let config = agent.path().join("config.yml");
		std::fs::write(&config, "display:\n  collapseCompacted: true\n").unwrap();
		assert_eq!(history_var(&env, Some(&[])), None);
	}
}

/// The version in `omp --version`'s output (`omp/18.8.6`, maybe more
/// after it).
pub fn version_in(out: &[u8]) -> Option<String> {
	String::from_utf8_lossy(out)
		.split_whitespace()
		.find_map(|word| word.strip_prefix("omp/"))
		.filter(|version| crate::managed::plain(version))
		.map(str::to_owned)
}

/// The command that runs omp for Tern's own programs.
///
/// The command starting the omp Tern's own programs run (Carly, git's AI
/// help, cloud hand-offs, the agent list's omp): Tern's once it is installed
/// ([`Root::current`]), as panes run it first ([`crate::managed::pane_path`]),
/// else the user's ([`stencil_login::omp::command`]); `None` when there is
/// neither. Tern's needs no `PATH` entry, which a running Tern on Windows
/// only sees after a restart, nor a link in the user's shells.
pub fn command() -> Option<std::process::Command> {
	match Root::locate(&OMP)
		.map(|root| root.current().to_path_buf())
		.filter(|omp| omp.is_file())
	{
		Some(own) => Some(stencil_login::omp::command_at(&own)),
		None => stencil_login::omp::command(),
	}
}

/// The omp command Carly runs on (desktop windows and the daemon's hosted
/// Carlys alike): `$TERN_CARLY_OMP` (a development build, a test's stand-in),
/// else Tern's or the user's omp ([`command`]).
pub fn carly_command() -> Result<std::process::Command, String> {
	match std::env::var_os("TERN_CARLY_OMP").filter(|p| !p.is_empty()) {
		Some(program) => Ok(stencil_login::omp::command_at(program.as_ref())),
		None => command()
			.ok_or_else(|| stencil_i18n::tr!("cli.omp.omp_not_found_carly_runs_on_omp").into_owned()),
	}
}

/// [`carly_command`] for the Carlys the daemon hosts for other devices'
/// windows (a phone, a browser tab).
///
/// A missing omp is named as this machine's, which the window asking runs
/// nothing of, as git's AI help on a host says it.
#[cfg(hosts)]
pub fn hosted_carly_command() -> Result<std::process::Command, String> {
	carly_command().map_err(|_| {
		stencil_i18n::tr!(
			"cli.omp.omp_not_found_on_carly_runs_on",
			value_1 = stencil_i18n::Arg::display(&(crate::daemon::identity::hostname())),
		)
	})
}
