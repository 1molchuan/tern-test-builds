//! Consoles of a GUI-subsystem program on Windows. Such a program (Tern's
//! `tern.exe`) starts with no console, so every console program it runs
//! would open a console window of its own unless started
//! [`windowless`]; and its command-line modes borrow the console they were
//! typed in (`attach_parent`, Windows only). Elsewhere a program has no
//! console window to speak of and [`windowless`] leaves the command as it
//! is.

use std::process::Command;

/// `command` set to start a console program without a console window
/// (`CREATE_NO_WINDOW` on Windows; nothing elsewhere): for helpers run in
/// the background (`git`, `tar`, `tailscale`) whose output is piped or
/// discarded. It replaces the command's creation flags, so it suits
/// commands that set none of their own.
#[cfg_attr(
	not(windows),
	expect(clippy::missing_const_for_fn, reason = "the Windows body sets creation flags")
)]
pub fn windowless(command: &mut Command) -> &mut Command {
	#[cfg(windows)]
	{
		use std::os::windows::process::CommandExt as _;

		use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
		command.creation_flags(CREATE_NO_WINDOW);
	}
	command
}

/// Gives a GUI-subsystem program run from a console (`tern.exe ls` typed in
/// PowerShell) that console's input and output: when a standard handle is
/// missing (or invalid), attaches to the parent process's console and
/// points each such handle at it (`CONIN$`, `CONOUT$`). Handles the caller
/// passed (pipes, files, the console handles `tern.com` hands down) are
/// kept as they are, and without a parent console nothing changes. Call it
/// first thing in a command-line mode, never in a windowed one.
#[cfg(windows)]
pub fn attach_parent() {
	use windows_sys::{
		Win32::{
			Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
			Storage::FileSystem::{
				CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_UNKNOWN, GetFileType,
				OPEN_EXISTING,
			},
			System::Console::{
				ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
				STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetStdHandle,
			},
		},
		core::w,
	};

	let standard = [
		(STD_INPUT_HANDLE, w!("CONIN$")),
		(STD_OUTPUT_HANDLE, w!("CONOUT$")),
		(STD_ERROR_HANDLE, w!("CONOUT$")),
	];
	let usable = |id: STD_HANDLE| {
		// SAFETY: no pointers; any id is answered.
		let handle = unsafe { GetStdHandle(id) };
		if handle.is_null() || handle == INVALID_HANDLE_VALUE {
			return false;
		}
		// SAFETY: GetFileType takes any handle value, reporting a stale one
		// as unknown.
		unsafe { GetFileType(handle) != FILE_TYPE_UNKNOWN }
	};
	if standard.iter().all(|&(id, _)| usable(id)) {
		return;
	}
	// SAFETY: no pointers; fails when the parent has no console or this
	// process already has one.
	if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } == 0 {
		return;
	}
	for (id, device) in standard {
		if usable(id) {
			continue;
		}
		// SAFETY: `device` is a NUL-terminated static string; the handle
		// stays open for the process's life as its standard handle.
		unsafe {
			let handle = CreateFileW(
				device,
				GENERIC_READ | GENERIC_WRITE,
				FILE_SHARE_READ | FILE_SHARE_WRITE,
				std::ptr::null(),
				OPEN_EXISTING,
				0,
				std::ptr::null_mut(),
			);
			if handle != INVALID_HANDLE_VALUE {
				SetStdHandle(id, handle);
			}
		}
	}
}
