//! The user's omp as Tern runs it.
//!
//! Carly (`omp --mode rpc`) and the git AI help (`omp auth-gateway stdio`)
//! both start it from [`command`], in the environment a pane running `omp`
//! starts from ([`login_env::pane`]: the login shell's `PATH`).
//!
//! A login shell's `PATH` lacks what only the interactive profile adds
//! (`.zshrc`, where bun's installer puts `~/.bun/bin`), so omp is also looked
//! for where it installs, and runs with its own directory on `PATH`: omp from
//! `bun install -g` is a `#!/usr/bin/env bun` script beside `bun`.

use std::{ffi::OsString, path::PathBuf, process::Command, sync::OnceLock};

use crate::login_env;

/// The command starting the user's omp; `None` when none is installed. The
/// caller adds the arguments, the directory and the pipes.
///
/// omp is the first on the login shell's `PATH`, else in its install
/// directories: `~/.local/bin` from its installer and `~/.bun/bin` from `bun
/// install -g` (`%LOCALAPPDATA%\omp` and `%USERPROFILE%\.bun\bin` on
/// Windows). The first omp found is kept for the life of the process; until
/// one is, every call looks again, and the first waits for the login shell to
/// report `PATH`.
pub fn command() -> Option<Command> {
	static FOUND: OnceLock<Launch> = OnceLock::new();
	let env = env();
	if let Some(launch) = FOUND.get() {
		return Some(launch.command(env));
	}
	let found = Launch::new(find(env)?, env);
	Some(FOUND.get_or_init(|| found).command(env))
}

/// [`command`] for the omp at `program` (a development build) instead of the
/// user's.
pub fn command_at(program: PathBuf) -> Command {
	let env = env();
	Launch::new(program, env).command(env)
}

/// The environment omp is found and run in: a pane's running `omp`; `None`
/// inherits this process's (Windows).
fn env() -> Option<&'static [(String, String)]> {
	login_env::pane("omp", &[])
}

/// An omp and how it starts.
struct Launch {
	/// The executable.
	program: PathBuf,
	/// `PATH` with the executable's directory first, when the environment's
	/// lacks it.
	path:    Option<OsString>,
}

impl Launch {
	/// `program` run in `env`.
	fn new(program: PathBuf, env: Option<&[(String, String)]>) -> Self {
		let path = search_path(env);
		let path = program
			.parent()
			.filter(|dir| !dir.as_os_str().is_empty() && !path.iter().any(|entry| entry == dir))
			.and_then(|dir| {
				std::env::join_paths(std::iter::once(dir).chain(path.iter().map(PathBuf::as_path))).ok()
			});
		Self { program, path }
	}

	/// The command starting it in `env`, without a console window.
	fn command(&self, env: Option<&[(String, String)]>) -> Command {
		let mut command = Command::new(&self.program);
		if let Some(env) = env {
			command
				.env_clear()
				.envs(env.iter().map(|(key, value)| (key, value)));
		}
		if let Some(path) = &self.path {
			command.env("PATH", path);
		}
		stencil_platform::console::windowless(&mut command);
		command
	}
}

/// The omp executable in `env` ([`command`] says where it is looked for).
fn find(env: Option<&[(String, String)]>) -> Option<PathBuf> {
	let under = |key: &str, dir: &[&str]| {
		var(env, key).map(|root| {
			dir.iter()
				.fold(PathBuf::from(root), |path, part| path.join(part))
		})
	};
	let installs = if cfg!(windows) {
		[under("LOCALAPPDATA", &["omp"]), under("USERPROFILE", &[".bun", "bin"])]
	} else {
		[under("HOME", &[".local", "bin"]), under("HOME", &[".bun", "bin"])]
	};
	let name = if cfg!(windows) { "omp.exe" } else { "omp" };
	search_path(env)
		.into_iter()
		.chain(installs.into_iter().flatten())
		.map(|dir| dir.join(name))
		.find(|file| file.is_file())
}

/// `key` in `env`, or in this process's environment when `env` is `None`.
fn var(env: Option<&[(String, String)]>, key: &str) -> Option<OsString> {
	match env {
		Some(env) => env
			.iter()
			.find(|(name, _)| name == key)
			.map(|(_, value)| OsString::from(value)),
		None => std::env::var_os(key),
	}
}

/// The non-empty directories on `env`'s `PATH` ([`var`]).
fn search_path(env: Option<&[(String, String)]>) -> Vec<PathBuf> {
	var(env, "PATH")
		.map(|path| {
			std::env::split_paths(&path)
				.filter(|dir| !dir.as_os_str().is_empty())
				.collect()
		})
		.unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
	use std::os::unix::fs::PermissionsExt;

	use super::*;

	#[test]
	fn omp_off_path_is_found_where_it_installs_and_runs_beside_its_interpreter() {
		let home = std::env::temp_dir().join(format!("tern-omp-home-{}", std::process::id()));
		let bin = home.join(".bun").join("bin");
		std::fs::create_dir_all(&bin).unwrap();
		let executable = |name: &str, body: &str| {
			let file = bin.join(name);
			std::fs::write(&file, body).unwrap();
			std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
		};
		// What `bun install -g` leaves: a script run by the interpreter beside
		// it.
		executable("fake-bun", "#!/bin/sh\nexec /bin/sh \"$@\"\n");
		executable("omp", "#!/usr/bin/env fake-bun\necho \"omp $1\"\n");
		let env = [
			(String::from("PATH"), String::from("/usr/bin:/bin")),
			(String::from("HOME"), home.display().to_string()),
		];
		let program = find(Some(&env));
		let output = program.clone().map(|program| {
			Launch::new(program, Some(&env))
				.command(Some(&env))
				.arg("--version")
				.output()
		});
		std::fs::remove_dir_all(&home).unwrap();
		assert_eq!(program, Some(bin.join("omp")));
		let output = output.unwrap().unwrap();
		assert_eq!(
			String::from_utf8_lossy(&output.stdout),
			"omp --version\n",
			"{}",
			String::from_utf8_lossy(&output.stderr)
		);
	}
}
