//! `tern remote replace FOLDER PROGRAM`: puts this Tern, a distribution of
//! one's own ([`crate::dist`]), in the place of the one at PROGRAM, whoever
//! made that. `tern remote setup` runs it on the host, from the package it
//! sent there, once the user said so or to update an older one of its own
//! (`setup`); by hand nobody needs it.
//!
//! FOLDER holds the package's archive, and its signed manifest and signature
//! in base64 ([`MANIFEST`], [`SIGNATURE`]): this Tern checks them with the key
//! built into it before anything is touched
//! ([`update::install_package`]). Then what is there is set aside, the package
//! put in and asked its version, and this user's own service, when it runs,
//! started again as it. Should any of that fail, what was there goes back and
//! the service starts again as before. Nothing but that service is stopped: the
//! session daemon and its programs run on, as do windows (on Windows from the
//! files set aside).
//!
//! Where the service runs another Tern than PROGRAM, that one is replaced: it
//! is what windows connect to.
//!
//! Answers as `setup`'s scripts do: `@tern` (the program to run from now on)
//! and `@version`, or `@error`.

use std::{
	fs,
	path::{Path, PathBuf},
	process::ExitCode,
};

use stencil_encoding::base64::{Engine as _, STANDARD};

use super::install;
use crate::{
	dist::CONFIG,
	update::{self, Install},
};

/// The signed manifest in FOLDER, in base64.
pub(super) const MANIFEST: &str = "manifest.b64";
/// Its signature there, in base64.
pub(super) const SIGNATURE: &str = "signature.b64";

/// `tern remote replace FOLDER PROGRAM`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let _span = tracing::debug_span!("remote_replace").entered();
	let [folder, program] = args else {
		stencil_trace::errln!("usage: tern remote replace FOLDER PROGRAM");
		return ExitCode::from(2);
	};
	match replace(Path::new(folder), Path::new(program)) {
		Ok((tern, version)) => {
			stencil_trace::outln!("@tern={}", tern.display());
			stencil_trace::outln!("@version=tern {version}");
			ExitCode::SUCCESS
		},
		Err(why) => {
			// Not a warning: those reach standard error, which `setup` shows too.
			tracing::info!(error = %why, "cannot replace the Tern here");
			stencil_trace::outln!("@error={}", why.replace(['\r', '\n'], " "));
			ExitCode::FAILURE
		},
	}
}

/// Replaces the Tern at `program` with the package in `folder`: the program
/// to run from now on, and its version.
///
/// # Errors
/// What failed; the Tern there is as it was.
fn replace(folder: &Path, program: &Path) -> Result<(PathBuf, String), String> {
	let read = |name: &str| {
		let path = folder.join(name);
		let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
		STANDARD
			.decode(text.trim())
			.map_err(|e| format!("{}: {e}", path.display()))
	};
	let (manifest, signature) = (read(MANIFEST)?, read(SIGNATURE)?);
	let service = install::own_running()?;
	let found = installed(program)?;
	let served = service
		.as_ref()
		.and_then(|own| own.program.as_deref())
		.and_then(|program| installed(program).ok())
		.filter(|served| *served != found);
	let (exe, tern) = match served {
		Some(served) => (served.clone(), served),
		None => (found, program.to_path_buf()),
	};
	let install = Install::locate(&exe)?;
	let mut restarted = false;
	let version = update::install_package(CONFIG, folder, (&manifest, &signature), &install, || {
		let Some(own) = &service else {
			return Ok(());
		};
		restarted = true;
		own.restart(&exe)
	});
	let version = version.map_err(|why| {
		// The files are back; the service may have stopped or run the build
		// that went.
		match service
			.as_ref()
			.filter(|_| restarted)
			.map(|own| own.restart(&exe))
		{
			Some(Err(again)) => stencil_i18n::tr!(
				"daemon.remote_replace.old_service_not_back",
				why = stencil_i18n::Arg::display(&why),
				again = stencil_i18n::Arg::display(&again),
			),
			Some(Ok(())) | None => why,
		}
	})?;
	Ok((tern, version))
}

/// The executable an install replaces for `program`: where its links lead,
/// and on Windows the `tern.exe` its console launcher `tern.com` starts.
///
/// # Errors
/// There is none.
fn installed(program: &Path) -> Result<PathBuf, String> {
	if cfg!(windows) {
		// Not resolved: that spells it as `\\?\`, which `tar.exe` reads ill.
		return Ok(program.with_extension("exe"));
	}
	program
		.canonicalize()
		.map_err(|e| format!("{}: {e}", program.display()))
}
