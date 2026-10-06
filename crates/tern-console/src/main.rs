//! `tern.com`: Tern's console launcher on Windows. `tern.exe` is a
//! GUI-subsystem program (launching Tern opens no console window), and
//! cmd and PowerShell neither wait for such a program nor hand it their
//! console. This console-subsystem program, installed as `tern.com` beside
//! `tern.exe`, is what a typed `tern` runs (`PATHEXT` lists `.COM` before
//! `.EXE`): it runs the `tern.exe` beside it with the same arguments and
//! this console's standard handles, waits for it and exits with its code,
//! so `tern ls` prints where it was typed and `tern open --wait` blocks.
//! `tern.exe` runs in a job that ends it when the launcher ends (Ctrl+C, the
//! console closing); what it starts itself (the session daemon, windows)
//! leaves the job and keeps running. It also gets `TERN_CONSOLE_LAUNCHER`
//! (named again in `crates/tern/src/main.rs`), on which a window launch
//! (`tern`, `tern DIR`) restarts itself outside the job and returns at once.
//!
//! On other platforms `tern` is a console program already and this
//! launcher only says so.

#[cfg(windows)]
fn main() {
	let code = run().unwrap_or_else(|error| {
		eprintln!("tern: {error}");
		1
	});
	std::process::exit(code);
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
	eprintln!("tern-console is Tern's Windows console launcher (tern.com); run tern itself here");
	std::process::ExitCode::FAILURE
}

/// Runs the `tern.exe` beside this launcher with its arguments and
/// standard handles; its exit code.
///
/// # Errors
/// Finding this launcher, starting `tern.exe` or waiting for it failed.
#[cfg(windows)]
fn run() -> std::io::Result<i32> {
	let exe = std::env::current_exe()?.with_file_name("tern.exe");
	let mut child = std::process::Command::new(&exe)
		.args(std::env::args_os().skip(1))
		.env("TERN_CONSOLE_LAUNCHER", "1")
		.spawn()
		.map_err(|error| std::io::Error::new(error.kind(), format!("{}: {error}", exe.display())))?;
	let _job = kill_on_close(&child);
	// `code` is always there on Windows.
	Ok(child.wait()?.code().unwrap_or(1))
}

/// A job holding `child` that ends it when the job's last handle (the one
/// returned) closes, which the launcher's exit does however it exits. The
/// processes `child` starts leave the job silently (the session daemon and
/// windows outlive the command that started them); any it started before
/// joining were never in it. `None` when the job can't be set up: `child`
/// then merely outlives an interrupted launcher.
#[cfg(windows)]
fn kill_on_close(child: &std::process::Child) -> Option<std::os::windows::io::OwnedHandle> {
	use std::os::windows::io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle};

	use windows_sys::Win32::System::JobObjects::{
		AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
		JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
		JobObjectExtendedLimitInformation, SetInformationJobObject,
	};

	// SAFETY: no attributes, no name.
	let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
	if job.is_null() {
		return None;
	}
	// SAFETY: `job` is a fresh handle this function owns.
	let job = unsafe { OwnedHandle::from_raw_handle(job) };
	let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
	limits.BasicLimitInformation.LimitFlags =
		JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
	// SAFETY: `limits` is the extended limit information the class names,
	// alive for the call; both handles are open.
	let joined = unsafe {
		SetInformationJobObject(
			job.as_raw_handle(),
			JobObjectExtendedLimitInformation,
			(&raw const limits).cast(),
			size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
		) != 0
			&& AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0
	};
	joined.then_some(job)
}
