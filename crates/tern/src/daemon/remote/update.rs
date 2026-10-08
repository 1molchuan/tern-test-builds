//! `tern remote update`: brings this machine's system service (`tern remote
//! install`), or as its user a user's own service (`tern remote install
//! --user`), to the newest build.stencil.so build of its target.
//!
//! Run from the installation the service runs: as root for the system
//! service (`sudo tern remote update`), as the user for theirs, root's own
//! included (`tern remote update`, restarting it through their systemd
//! manager or launchd's `gui/<uid>` domain). Builds are for accounts with
//! Tern access, and a server rarely has a browser, so it signs in with a
//! device code ([`account::device_code`]): the link it prints opens
//! anywhere, and once the code is confirmed there it goes on with an access
//! token it keeps nowhere. It installs the build as an update does
//! ([`update::install_newest`]: checked, unpacked, swapped in, the old
//! build renamed aside for the programs still running it) and restarts the
//! service if it runs, which tells connected windows: they reconnect at
//! once, and each user's session daemon becomes the new build in place as
//! their first window does ([`super::login`]), every program running on.
//!
//! A user's own service also updates over the link ([`over_link`]): a
//! window that resolved the newest build of the service's target sends it
//! (`ClientMsg::Update`), the service installs it the same way and starts
//! itself again as it (`serve`). The window keeps its sign-in; the service
//! only downloads what the build service's short-lived link names.

use std::{
	path::Path,
	process::{Command, ExitCode, Stdio},
};

use stencil_login::env::Account;

use super::{
	install::{LAUNCHD_LABEL, SYSTEMD_UNIT, user_service_path},
	proto::Build,
};
use crate::{
	account::{self, TokenError},
	update::{self, Install},
};

/// The installation a service running `exe` updates over the link: a
/// user's own service (`user`) of a packaged build in a folder it may
/// write. The system service installs only as root, at an
/// administrator's word (`sudo tern remote update`).
pub(super) fn updatable(user: bool, exe: &Path) -> Option<Install> {
	if !user {
		return None;
	}
	match update::installation(exe) {
		Ok(install) => Some(install),
		Err(why) => {
			tracing::info!(why = %why, "this service takes no updates over the link");
			None
		},
	}
}

/// Installs `build`, which a window resolved for this service's target,
/// over `install`, reporting bytes downloaded and the build's size:
/// `Ok(true)` once it is in place (the caller starts it in this one's
/// stead), `Ok(false)` when `running` — the commit this service runs — is
/// already that build.
///
/// # Errors
/// The download failed its checks, the package isn't signed like this
/// Tern (macOS), or the swap failed and was rolled back.
pub(super) fn over_link(
	build: Build,
	install: &Install,
	running: Option<&str>,
	progress: &mut dyn FnMut(u64, u64),
) -> Result<bool, String> {
	let _span = tracing::debug_span!("remote_update_over_link").entered();
	if running == Some(build.commit.as_str()) {
		return Ok(false);
	}
	let size = build.size;
	let offer = update::Offer::from(build);
	tracing::info!(build = %offer.release.label(), bytes = size, "update over the link started");
	update::install_offer(&offer, install, &mut |downloaded| progress(downloaded, size))?;
	Ok(true)
}

/// `tern remote update`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let _span = tracing::debug_span!("remote_update").entered();
	if !args.is_empty() {
		eprintln!("usage: tern remote update");
		return ExitCode::from(2);
	}
	let fail = |message: &str| {
		eprintln!("tern remote update: {message}");
		ExitCode::FAILURE
	};
	// This user's own service (root's too), else, as root, the system's.
	let user = Account::current().is_some_and(|account| user_service_path(&account.home).exists());
	// SAFETY: geteuid has no preconditions.
	if !user && unsafe { libc::geteuid() } != 0 {
		return fail(
			"run it as root, as the service runs: sudo tern remote update (or install your own with \
			 tern remote install --user)",
		);
	}
	let install = match std::env::current_exe()
		.and_then(|exe| exe.canonicalize())
		.map_err(|e| format!("Tern can't find itself: {e}"))
		.and_then(|exe| update::installation(&exe))
	{
		Ok(install) => install,
		Err(why) => return fail(&why),
	};
	let origin = account::origin();
	let code = match account::device_code(&origin) {
		Ok(code) => code,
		Err(why) => return fail(&format!("cannot sign in: {why}")),
	};
	println!("Sign in to download Tern: open {}", code.verify_url);
	println!("and confirm the code {}.", code.user_code);
	let token = match account::device_token(&origin, &code) {
		Ok(account::Tokens { access_token: Some(token), .. }) => token,
		Ok(_) => return fail("the sign-in server sent no access token"),
		Err(TokenError::Denied(why)) => {
			return fail(&format!("{why} (Tern's waitlist: {})", account::waitlist_url(&origin)));
		},
		Err(error) => return fail(error.message()),
	};
	let current =
		format!("{} ({})", crate::VERSION, update::short(crate::commit().unwrap_or_default()));
	let installed =
		update::install_newest(&update::build_url(), &install, &token, &mut |release, size| {
			#[expect(clippy::cast_precision_loss, reason = "a size in MB for people")]
			let mb = size as f64 / 1e6;
			println!("Downloading Tern {}, {mb:.1} MB…", release.label());
		});
	match installed {
		Ok(Some(release)) => println!("Installed Tern {} over {current}.", release.label()),
		Ok(None) => {
			println!("Tern {current} is the newest build.");
			return ExitCode::SUCCESS;
		},
		Err(why) => return fail(&why),
	}
	match running(user) {
		Ok(false) => println!("The service isn't running; it runs the new build once started."),
		Ok(true) => match restart(user) {
			Ok(()) => println!(
				"Restarted the service: connected windows reconnect at once, and each user's session \
				 daemon becomes the new build as they do, its programs running on."
			),
			Err(why) => return fail(&format!("cannot restart the service: {why}")),
		},
		Err(why) => return fail(&format!("restart the service to run the new build ({why})")),
	}
	ExitCode::SUCCESS
}

/// Whether the service (the user's own when `user`) runs (systemd) or is
/// loaded (launchd).
///
/// # Errors
/// The service manager could not be asked.
fn running(user: bool) -> Result<bool, String> {
	status(manager(user, &["is-active", "--quiet"], &["print"]).stderr(Stdio::null()))
}

/// Restarts the service: it tells connected windows, which reconnect.
///
/// # Errors
/// The service manager could not be asked, or failed (it said why on
/// standard error).
fn restart(user: bool) -> Result<(), String> {
	let mut command = manager(user, &["restart"], &["kickstart", "-k"]);
	if status(&mut command)? {
		Ok(())
	} else {
		Err(format!("{} failed", command.get_program().to_string_lossy()))
	}
}

/// The service manager's command about the service: `systemctl
/// <systemctl…> tern-remote.service`, on macOS `launchctl <launchctl…>
/// system/so.stencil.tern.remote`; for the `user`'s own, `systemctl --user`
/// and launchd's `gui/<uid>` domain.
fn manager(user: bool, systemctl: &[&str], launchctl: &[&str]) -> Command {
	if cfg!(target_os = "macos") {
		let domain = if user {
			// SAFETY: getuid has no preconditions.
			format!("gui/{}", unsafe { libc::getuid() })
		} else {
			String::from("system")
		};
		let mut command = Command::new("/bin/launchctl");
		command
			.args(launchctl)
			.arg(format!("{domain}/{LAUNCHD_LABEL}"));
		command
	} else {
		let mut command = Command::new("systemctl");
		if user {
			command.arg("--user");
		}
		command.args(systemctl).arg(SYSTEMD_UNIT);
		command
	}
}

/// Runs `command` without input or output: whether it succeeded.
///
/// # Errors
/// It could not start.
fn status(command: &mut Command) -> Result<bool, String> {
	command
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.status()
		.map(|s| s.success())
		.map_err(|e| format!("{}: {e}", command.get_program().to_string_lossy()))
}
