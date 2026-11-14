//! omp, the oh-my-pi coding agent's command line, as Tern's own programs
//! run it: the command (Tern's when it manages omp, [`crate::managed`],
//! else the user's), its version and the worktrees it opens tabs in.

pub(crate) mod worktree;

use crate::managed::{OMP, Root};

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
			.ok_or_else(|| String::from("omp not found: Carly runs on omp, install it from omp.sh")),
	}
}

/// [`carly_command`] for the Carlys the daemon hosts for other devices'
/// windows (a phone, a browser tab): a missing omp is named as this
/// machine's, which the window asking runs nothing of, as git's AI help on a
/// host says it.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn hosted_carly_command() -> Result<std::process::Command, String> {
	carly_command().map_err(|_| {
		format!(
			"omp not found on {}: Carly runs on omp there, install it from omp.sh",
			crate::daemon::identity::hostname()
		)
	})
}
