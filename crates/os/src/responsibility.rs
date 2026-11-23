//! The process macOS holds responsible for another.
//!
//! The responsible process is the one whose privacy permissions (System
//! Settings › Privacy & Security: Accessibility, Full Disk Access, Local
//! Network, …) the system checks when that other asks.
//!
//! A process inherits its parent's responsible process, so a shell a
//! terminal starts, and every program run in it, asks as the terminal app.
//! Once the responsible process exits, the processes it was responsible for
//! (and those they start) answer for themselves: a program run in a shell
//! that a since-exited Tern window started is no longer Tern to the system
//! and lacks every permission granted to Tern. [`disclaim`] starts a
//! process responsible for itself, as launchd and Launch Services start
//! apps: running an app bundle's executable, it holds that app's
//! permissions however its starter fares, and so do the programs it starts.

use std::{
	ffi::{CString, c_char, c_int},
	io,
	os::unix::{ffi::OsStrExt as _, process::CommandExt as _},
	process::Command,
	ptr,
};

unsafe extern "C" {
	/// libSystem's `responsibility_spawnattrs_setdisclaim` (libquarantine,
	/// private; Chromium, LLDB and Qt Creator start processes with it): a
	/// `posix_spawn` given `attr` starts a process responsible for itself
	/// when `disclaim` is nonzero. 0 on success, else an error number.
	fn responsibility_spawnattrs_setdisclaim(
		attr: *mut libc::posix_spawnattr_t,
		disclaim: c_int,
	) -> c_int;
}

/// Has `command` start a process responsible for itself, not for this
/// process's responsible process ([module docs](self)).
///
/// The child `command` forks prepares as always (working directory,
/// standard streams, process group, every other `pre_exec` hook), then runs
/// the program with `posix_spawn` (`POSIX_SPAWN_SETEXEC`, responsibility
/// disclaimed) in place of `exec`. Call it last: it takes `command`'s
/// program, arguments and environment as they are now, and its hook runs
/// after the ones added before it. The program must be a path (as
/// `std::env::current_exe` gives), not a name to look up on `PATH`;
/// `env_clear` and `arg0` are not carried over.
///
/// # Errors
/// When the program, an argument or an environment variable holds a NUL
/// byte, or the spawn attributes cannot be made. A program that does not
/// start fails `command`'s spawn, as an `exec` that fails does.
pub fn disclaim(command: &mut Command) -> io::Result<()> {
	let exec = Exec::new(command)?;
	// SAFETY: `Exec::run` is async-signal-safe: it reads memory allocated
	// before the fork and calls `posix_spawn`, which hands its arguments to
	// the kernel without allocating or taking locks.
	unsafe { command.pre_exec(move || exec.run()) };
	Ok(())
}

/// What the forked child runs in place of `exec` ([`disclaim`]), all of it
/// allocated in the parent.
struct Exec {
	/// `POSIX_SPAWN_SETEXEC`, responsibility disclaimed.
	attr:     libc::posix_spawnattr_t,
	/// The program's path.
	program:  CString,
	/// The arguments and environment entries `argv` and `envp` point into.
	_strings: Vec<CString>,
	/// The arguments, the program first; null-terminated.
	argv:     Vec<*mut c_char>,
	/// The environment, when `command` changes this process's;
	/// null-terminated. `None`: the child's own (`environ`), as `exec`
	/// would pass.
	envp:     Option<Vec<*mut c_char>>,
}

// SAFETY: the attributes and every pointer are this value's own, made in
// `Exec::new` and never written afterwards; `run` only reads them.
unsafe impl Send for Exec {}
// SAFETY: as for `Send`: shared references only read.
unsafe impl Sync for Exec {}

impl Exec {
	/// The program, arguments, environment and spawn attributes for
	/// `command`.
	fn new(command: &Command) -> io::Result<Self> {
		let c_string = |bytes: &[u8]| {
			CString::new(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))
		};
		let program = c_string(command.get_program().as_bytes())?;
		let mut strings = vec![program.clone()];
		for arg in command.get_args() {
			strings.push(c_string(arg.as_bytes())?);
		}
		let args = strings.len();
		let changed: Vec<_> = command.get_envs().collect();
		if !changed.is_empty() {
			let kept = std::env::vars_os()
				.filter(|(key, _)| changed.iter().all(|(name, _)| key.as_os_str() != *name));
			let set = changed
				.iter()
				.filter_map(|(key, value)| Some((key.to_os_string(), (*value)?.to_os_string())));
			for (key, value) in kept.chain(set) {
				let mut entry = key.as_bytes().to_vec();
				entry.push(b'=');
				entry.extend_from_slice(value.as_bytes());
				strings.push(c_string(entry.as_slice())?);
			}
		}
		let pointers = |strings: &[CString]| {
			strings
				.iter()
				.map(|s| s.as_ptr().cast_mut())
				.chain([ptr::null_mut()])
				.collect::<Vec<_>>()
		};
		let argv = pointers(&strings[..args]);
		let envp = (!changed.is_empty()).then(|| pointers(&strings[args..]));
		let mut attr: libc::posix_spawnattr_t = ptr::null_mut();
		// SAFETY: `attr` is valid for the call to initialize.
		let error = unsafe { libc::posix_spawnattr_init(&mut attr) };
		if error != 0 {
			return Err(io::Error::from_raw_os_error(error));
		}
		// From here `Drop` destroys the attributes.
		let mut exec = Self { attr, program, _strings: strings, argv, envp };
		// SAFETY: `exec.attr` was initialized above; the flag fits a
		// `c_short`.
		let error = unsafe {
			libc::posix_spawnattr_setflags(&mut exec.attr, libc::POSIX_SPAWN_SETEXEC as libc::c_short)
		};
		if error != 0 {
			return Err(io::Error::from_raw_os_error(error));
		}
		// SAFETY: as above; the call sets a field of the attributes.
		let error = unsafe { responsibility_spawnattrs_setdisclaim(&mut exec.attr, 1) };
		if error != 0 {
			return Err(io::Error::from_raw_os_error(error));
		}
		Ok(exec)
	}

	/// Runs the program in this (the forked) process's place, responsible
	/// for itself; returns only when it cannot.
	fn run(&self) -> io::Result<()> {
		let envp = match &self.envp {
			Some(envp) => envp.as_ptr(),
			// SAFETY: `_NSGetEnviron` returns the address of `environ`, which
			// the forked child's one thread alone reads.
			None => unsafe { *libc::_NSGetEnviron() }.cast_const(),
		};
		// SAFETY: the path, `argv` and `envp` are null-terminated and alive
		// (owned by `self`); `attr` was initialized in `new`. No process id
		// is asked for, and with `POSIX_SPAWN_SETEXEC` a call that succeeds
		// does not return.
		let error = unsafe {
			libc::posix_spawn(
				ptr::null_mut(),
				self.program.as_ptr(),
				ptr::null(),
				&self.attr,
				self.argv.as_ptr(),
				envp,
			)
		};
		Err(io::Error::from_raw_os_error(error))
	}
}

impl Drop for Exec {
	fn drop(&mut self) {
		// SAFETY: `attr` was initialized in `new` and is destroyed once.
		unsafe { libc::posix_spawnattr_destroy(&mut self.attr) };
	}
}

#[cfg(test)]
mod tests {
	use std::process::{Child, Stdio};

	use super::*;

	unsafe extern "C" {
		/// libSystem's (private): the process `pid`'s responsible process.
		fn responsibility_get_pid_responsible_for_pid(pid: libc::pid_t) -> libc::pid_t;
	}

	/// The process responsible for `pid`.
	fn responsible(pid: u32) -> libc::pid_t {
		let pid = libc::pid_t::try_from(pid).expect("a process id");
		// SAFETY: a query by process id; no memory is passed.
		unsafe { responsibility_get_pid_responsible_for_pid(pid) }
	}

	/// A `sleep` that runs until killed, disclaimed or not.
	fn sleeper(disclaimed: bool) -> Child {
		let mut command = Command::new("/bin/sleep");
		command.arg("30").stdin(Stdio::null()).stdout(Stdio::null());
		if disclaimed {
			disclaim(&mut command).expect("disclaim");
		}
		command.spawn().expect("spawn /bin/sleep")
	}

	/// A disclaimed child is responsible for itself; another answers as
	/// this process does.
	#[test]
	fn disclaimed_child_is_its_own_responsible_process() {
		let mut plain = sleeper(false);
		let mut own = sleeper(true);
		let plain_responsible = responsible(plain.id());
		let own_responsible = responsible(own.id());
		let _ = plain.kill();
		let _ = own.kill();
		let _ = plain.wait();
		let _ = own.wait();
		assert_eq!(plain_responsible, responsible(std::process::id()));
		assert_eq!(own_responsible, libc::pid_t::try_from(own.id()).expect("a process id"));
	}

	/// The program gets `command`'s arguments, standard streams and
	/// environment changes, and the rest of this process's environment.
	#[test]
	#[expect(clippy::literal_string_with_formatting_args, reason = "shell parameter expansions")]
	fn disclaimed_child_gets_arguments_and_environment() {
		let mut command = Command::new("/bin/sh");
		command
			.args([
				"-c",
				r#"printf '%s|%s|%s|%s' "$1" "$STENCIL_PROBE" "${PATH:+kept}" "${HOME-gone}""#,
				"sh",
				"one two",
			])
			.env("STENCIL_PROBE", "set")
			.env_remove("HOME")
			.stdout(Stdio::piped());
		disclaim(&mut command).expect("disclaim");
		let output = command.output().expect("run /bin/sh");
		assert!(output.status.success());
		assert_eq!(String::from_utf8_lossy(&output.stdout), "one two|set|kept|gone");
	}

	/// A program that cannot start fails the spawn, as `exec` would.
	#[test]
	fn missing_program_fails_the_spawn() {
		let mut command = Command::new("/nonexistent/stencil-probe");
		disclaim(&mut command).expect("disclaim");
		let error = command.spawn().expect_err("no such program");
		assert_eq!(error.kind(), io::ErrorKind::NotFound);
	}
}
