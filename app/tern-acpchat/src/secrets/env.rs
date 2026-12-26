//! How an agent's commands get the secrets its chat was given: as variables
//! of the shells it runs, never as text the model reads.
//!
//! An agent starts its own shell for each command, with the variables it
//! was started with; nothing reaches into it afterwards. So the chat keeps
//! the secrets in a file only its user may read and has every shell the
//! agent starts read that file first: bash by `BASH_ENV`, zsh by a
//! `ZDOTDIR` whose `.zshenv` hands the user's own directory back, reads
//! their `.zshenv`, then the file. A secret given while the chat runs is
//! there for the next command.
//!
//! bash skips `BASH_ENV` when it is the outermost shell and its input is a
//! socket, as an agent written for Node starts it: it takes itself for a
//! remote shell and reads `~/.bashrc` instead. [`Shells::env`] therefore
//! says the agent runs one shell deep.
//!
//! The file and its directory (`secrets/<pid>` under the chats' state) go
//! when the chat does; [`Shells::open`] removes what a chat that was killed
//! left behind.

use std::{
	ffi::OsString,
	fs,
	io::{self, Write},
	path::{Path, PathBuf},
};

use stencil_os::fs::{private_dirs, private_files};

const DIR: &str = "secrets";
/// The variables, a line each.
const VARS: &str = "vars.sh";
const BASH: &str = "bash.sh";
const ZSH: &str = "zsh";

/// The variable naming the file of secrets, for the shells' startup files.
const FILE_VAR: &str = "TERN_AGENT_SECRETS";
/// The user's own `BASH_ENV` and `ZDOTDIR`, read and handed back.
const USERS_BASH_ENV: &str = "TERN_USERS_BASH_ENV";
const USERS_ZDOTDIR: &str = "TERN_USERS_ZDOTDIR";

const BASH_SOURCE: &str = r#"# Tern: your own BASH_ENV, then the secrets this chat was given by name.
if [ -n "${TERN_USERS_BASH_ENV:-}" ] && [ -r "$TERN_USERS_BASH_ENV" ]; then . "$TERN_USERS_BASH_ENV"; fi
if [ -r "${TERN_AGENT_SECRETS:-}" ]; then . "$TERN_AGENT_SECRETS"; fi
"#;

const ZSH_SOURCE: &str = r#"# Tern: hands your ZDOTDIR back and reads your own .zshenv, then the secrets
# this chat was given by name.
if [ -n "${TERN_USERS_ZDOTDIR+x}" ]; then ZDOTDIR=$TERN_USERS_ZDOTDIR; else unset ZDOTDIR; fi
if [ -r "${ZDOTDIR:-$HOME}/.zshenv" ]; then . "${ZDOTDIR:-$HOME}/.zshenv"; fi
if [ -r "${TERN_AGENT_SECRETS:-}" ]; then . "$TERN_AGENT_SECRETS"; fi
"#;

/// The files an agent's shells read a chat's secrets from.
#[derive(Debug)]
pub struct Shells {
	dir: PathBuf,
}

impl Shells {
	/// Makes them under `state_dir` for this process, with no secret yet,
	/// and removes those of chats that are gone.
	///
	/// # Errors
	/// A directory or file cannot be made.
	pub fn open(state_dir: &Path) -> io::Result<Self> {
		let all = state_dir.join(DIR);
		private_dirs().recursive(true).create(&all)?;
		sweep(&all);
		let dir = all.join(std::process::id().to_string());
		// A process before this one had its id and was killed.
		let _ = fs::remove_dir_all(&dir);
		private_dirs().create(&dir)?;
		private_dirs().create(dir.join(ZSH))?;
		write(&dir.join(BASH), BASH_SOURCE)?;
		write(&dir.join(ZSH).join(".zshenv"), ZSH_SOURCE)?;
		let shells = Self { dir };
		shells.give(std::iter::empty())?;
		Ok(shells)
	}

	/// What the agent is started with beyond its own variables, so that the
	/// shells it runs read the file: `own` reads this process's.
	pub fn env(&self, own: impl Fn(&str) -> Option<OsString>) -> Vec<(String, OsString)> {
		let mut env = vec![
			(FILE_VAR.to_owned(), self.dir.join(VARS).into_os_string()),
			("BASH_ENV".to_owned(), self.dir.join(BASH).into_os_string()),
			("ZDOTDIR".to_owned(), self.dir.join(ZSH).into_os_string()),
		];
		if let Some(users) = own("BASH_ENV").filter(|users| !users.is_empty()) {
			env.push((USERS_BASH_ENV.to_owned(), users));
		}
		if let Some(users) = own("ZDOTDIR") {
			env.push((USERS_ZDOTDIR.to_owned(), users));
		}
		// One shell deep, so that bash reads `BASH_ENV` (the module's note).
		let depth = own("SHLVL").and_then(|depth| depth.to_str()?.trim().parse::<u32>().ok());
		if depth.is_none_or(|depth| depth < 1) {
			env.push(("SHLVL".to_owned(), "1".into()));
		}
		env
	}

	/// Makes `vars` (name and value) the secrets the shells get, in place of
	/// those before.
	///
	/// # Errors
	/// The file cannot be written; the shells keep what they had.
	pub fn give<'a>(&self, vars: impl Iterator<Item = (&'a str, &'a str)>) -> io::Result<()> {
		let mut text = String::new();
		for (name, value) in vars {
			text.push_str("export ");
			text.push_str(name);
			text.push('=');
			quote(value, &mut text);
			text.push('\n');
		}
		// Whole or not at all: a shell starting now reads one or the other.
		let fresh = self.dir.join(format!("{VARS}.new"));
		write(&fresh, &text)?;
		fs::rename(&fresh, self.dir.join(VARS))
	}
}

impl Drop for Shells {
	fn drop(&mut self) {
		if let Err(error) = fs::remove_dir_all(&self.dir) {
			tracing::warn!(%error, "a chat's secrets file stays behind");
		}
	}
}

/// `value` as a word every POSIX shell reads back unchanged: in single
/// quotes, a quote of its own stepping out of them.
fn quote(value: &str, out: &mut String) {
	out.push('\'');
	for c in value.chars() {
		if c == '\'' {
			out.push_str("'\\''");
		} else {
			out.push(c);
		}
	}
	out.push('\'');
}

/// Writes `text` to a new file only the user may read, replacing any.
fn write(path: &Path, text: &str) -> io::Result<()> {
	let _ = fs::remove_file(path);
	let mut file = private_files().write(true).create_new(true).open(path)?;
	file.write_all(text.as_bytes())
}

/// Removes the directories in `all` of processes that are gone.
fn sweep(all: &Path) {
	let Ok(entries) = fs::read_dir(all) else {
		return;
	};
	for entry in entries.filter_map(Result::ok) {
		let name = entry.file_name();
		let gone = name
			.to_str()
			.and_then(|name| name.parse::<u32>().ok())
			.is_some_and(|pid| !stencil_os::process::alive(pid));
		if gone && let Err(error) = fs::remove_dir_all(entry.path()) {
			tracing::warn!(%error, "a dead chat's secrets file stays behind");
		}
	}
}

#[cfg(all(test, unix))]
mod tests {
	use std::{os::unix::fs::PermissionsExt, process::Command};

	use super::*;

	fn state() -> PathBuf {
		let dir = std::env::temp_dir().join(format!(
			"tern-acpchat-secrets-{}-{:?}",
			std::process::id(),
			std::thread::current().id()
		));
		let _ = fs::remove_dir_all(&dir);
		dir
	}

	/// What `shell` prints of `$name` when started as an agent starts it,
	/// and for zsh of the directory its own startup files are in.
	fn seen(shells: &Shells, shell: &str, args: &[&str], name: &str) -> Option<String> {
		let users = |var: &str| (var == "ZDOTDIR").then(|| OsString::from("/nonexistent/zdot"));
		let dir = if shell.ends_with("zsh") {
			"${ZDOTDIR-none}"
		} else {
			"bash"
		};
		let out = Command::new(shell)
			.args(args)
			.arg(format!("printf %s \"${{{name}-unset}}|{dir}\""))
			.env_clear()
			.env("HOME", "/nonexistent/home")
			.env("PATH", "/usr/bin:/bin")
			.envs(shells.env(users))
			.output()
			.ok()?;
		out.status
			.success()
			.then(|| String::from_utf8_lossy(&out.stdout).into_owned())
	}

	#[test]
	fn the_shells_an_agent_starts_read_what_was_given_since_and_keep_the_users_own() {
		let state = state();
		let shells = Shells::open(&state).unwrap();
		let hard = "it's \"$HOME\" `id` \\ and\nmore";
		shells
			.give([("FIRST", "one"), ("HARD", hard)].into_iter())
			.unwrap();
		for (shell, args) in
			[("/bin/bash", &["-c"][..]), ("/bin/zsh", &["-c"]), ("/bin/bash", &["-lc"])]
		{
			if !Path::new(shell).exists() {
				continue;
			}
			// zsh has the user's own directory back for what it reads next.
			let own = if shell.ends_with("zsh") {
				"/nonexistent/zdot"
			} else {
				"bash"
			};
			let read = |name: &str| seen(&shells, shell, args, name);
			assert_eq!(read("FIRST"), Some(format!("one|{own}")), "{shell}");
			assert_eq!(read("HARD"), Some(format!("{hard}|{own}")), "{shell}: read back as given");
			assert_eq!(read("LATER"), Some(format!("unset|{own}")), "{shell}");
		}
		// Given while the chat runs: there for the next shell, the one taken
		// back gone.
		shells.give(std::iter::once(("LATER", "two"))).unwrap();
		if Path::new("/bin/zsh").exists() {
			let read = |name: &str| seen(&shells, "/bin/zsh", &["-c"], name);
			assert_eq!(read("LATER").as_deref(), Some("two|/nonexistent/zdot"));
			assert_eq!(read("FIRST").as_deref(), Some("unset|/nonexistent/zdot"));
		}
		let _ = fs::remove_dir_all(&state);
	}

	#[test]
	fn only_the_user_reads_the_file_and_it_goes_with_the_chat_or_the_next_one() {
		let state = state();
		let shells = Shells::open(&state).unwrap();
		shells.give(std::iter::once(("NAME", "value"))).unwrap();
		let dir = shells.dir.clone();
		let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
		assert_eq!((mode(&dir), mode(&dir.join(VARS))), (0o700, 0o600));
		// A chat that was killed left its directory: no process has this id.
		let dead = state.join(DIR).join("4294967294");
		fs::create_dir_all(&dead).unwrap();
		fs::write(dead.join(VARS), "export OLD='left'\n").unwrap();
		drop(shells);
		assert!(!dir.exists(), "gone with the chat");
		let next = Shells::open(&state).unwrap();
		assert!(!dead.exists(), "swept by the next chat");
		drop(next);
		let _ = fs::remove_dir_all(&state);
	}

	#[test]
	fn an_agent_started_outside_any_shell_is_said_to_run_one_deep() {
		let state = state();
		let shells = Shells::open(&state).unwrap();
		let depth = |own: Option<&str>| {
			let env = shells.env(|var| (var == "SHLVL").then(|| own.map(OsString::from)).flatten());
			env.into_iter()
				.find(|(name, _)| name == "SHLVL")
				.map(|(_, depth)| depth)
		};
		assert_eq!(depth(None), Some("1".into()));
		assert_eq!(depth(Some("0")), Some("1".into()));
		assert_eq!(depth(Some("2")), None, "its own depth stands");
		drop(shells);
		let _ = fs::remove_dir_all(&state);
	}
}
