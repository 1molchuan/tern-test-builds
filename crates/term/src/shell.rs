//! Shell integration: what makes zsh, bash, fish, PowerShell, xonsh and nushell
//! run Tern's 3-opcode shell bridge (`tbr;`) or fall back to standard OSC 133/7
//! shell integration.
//!
//! The scripts live in `crates/term/shell` and are embedded here. [`install`]
//! writes them out, and [`inject`] rewrites one shell's spawn so that it reads
//! them: zsh through `ZDOTDIR`, bash through `ENV` plus `--posix`, fish through
//! `XDG_DATA_DIRS`, PowerShell through `-NoExit -Command` after its profiles,
//! xonsh through `--rc` (the integration reads the user's own run control
//! files first), nushell through `-e` (which nu runs once it has read the
//! user's files). wsl.exe starts the user's login shell in WSL through
//! [`WSL_START`], which integrates a bash, a zsh or a fish as on Linux.
//! Every script puts the user's own startup files back in charge and clears the
//! variables it was started with, so integration applies to the shell the
//! terminal started and to no other. Once those files have run, each puts the
//! directories [`crate::PATH_PREPEND_ENV`] names first on `PATH` again.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use crate::pty::env::Env;

/// The zsh shim, installed as `$ZDOTDIR/.zshenv`.
const ZSH_ZSHENV: &str = include_str!("../shell/zsh/.zshenv");
/// The zsh integration, sourced by the shim.
const ZSH_INTEGRATION: &str = include_str!("../shell/zsh/kitty-integration");
/// The bash integration, sourced through `ENV` or `--rcfile`.
const BASH: &str = include_str!("../shell/bash/kitty.bash");
/// The fish integration, picked up through `XDG_DATA_DIRS`.
const FISH: &str = include_str!("../shell/fish/vendor_conf.d/kitty-shell-integration.fish");
/// The PowerShell integration, run by [`POWERSHELL_COMMAND`].
const POWERSHELL: &str = include_str!("../shell/powershell/kitty-integration.ps1");
/// The xonsh integration, xonsh's run control file (`--rc`).
const XONSH: &str = include_str!("../shell/xonsh/tern-integration.xsh");
/// The nushell integration, which nu sources through `-e` ([`nu_command`]).
const NU: &str = include_str!("../shell/nu/tern-integration.nu");

/// The variable naming the PowerShell integration's file for
/// [`POWERSHELL_COMMAND`].
const POWERSHELL_SCRIPT: &str = "KITTY_POWERSHELL_SCRIPT";

/// The command PowerShell runs after its profiles: the integration, read as
/// text and run as a script block, which the execution policy (`Restricted` by
/// default for Windows PowerShell) does not apply to as it would to a script
/// file. It runs in a scope of its own, where the strict mode and error
/// preference the profiles set don't stop it halfway. The path travels in
/// [`POWERSHELL_SCRIPT`], so no quoting is needed.
const POWERSHELL_COMMAND: &str =
	"& ([scriptblock]::Create([IO.File]::ReadAllText($env:KITTY_POWERSHELL_SCRIPT)))";

/// The PowerShell options a spawn may carry and still be integrated, lowercase:
/// the ones that leave an interactive session behind (`-NoLogo`, `-Login`,
/// `-NoProfile` and their short forms). Anything else may name a command or a
/// script, or clash with the `-NoExit -Command` added after them.
const POWERSHELL_OPTIONS: &[&str] = &["-nologo", "-nol", "-login", "-l", "-noprofile", "-nop"];

/// The xonsh options a spawn may carry and still be integrated: the ones that
/// leave an interactive session behind, besides `-i` and `-l` together (`-il`),
/// and [`XONSH_VALUED`]. Anything else may run a command or a script, or keep
/// the integration from being read (`--rc`, `--no-rc`) or from knowing it was
/// asked for (`--no-env`, `--load-origin-env`).
const XONSH_OPTIONS: &[&str] = &[
	"-i",
	"--interactive",
	"-l",
	"--login",
	"--no-script-cache",
	"--cache-everything",
	"--timings",
];

/// The xonsh options that take a value, as the next argument or after `=`
/// (`--shell-type=readline`; `-D` also as `-DNAME=VALUE`).
const XONSH_VALUED: &[&str] = &["-D", "-st", "--shell-type"];

/// The nushell options a spawn may carry and still be integrated: the ones
/// that leave an interactive session behind, besides `-i` and `-l` together
/// (`-il`), and [`NU_VALUED`]. Anything else may run a command or a script
/// (`-c`, `-e`, a file) or start no prompt at all (`--lsp`, `--mcp`).
const NU_OPTIONS: &[&str] = &[
	"-i",
	"--interactive",
	"-l",
	"--login",
	"-n",
	"--no-config-file",
	"--no-history",
	"--no-std-lib",
];

/// The nushell options that take a value, as the next argument or after `=`
/// (`--config=my.nu`).
const NU_VALUED: &[&str] = &[
	"-m",
	"--table-mode",
	"--error-style",
	"-I",
	"--include-path",
	"--config",
	"--env-config",
	"--config-home",
	"--plugin-config",
	"--log-level",
	"--log-target",
	"--log-file",
];

/// The wsl.exe options a spawn may carry and still be integrated, each with
/// its value as the next argument: the distribution, the user and the start
/// directory. Anything else runs a command (`--`, `--exec`, `--shell-type`)
/// or manages WSL. A leading `~` (start at home) is taken too.
const WSL_VALUED: &[&str] = &["-d", "--distribution", "-u", "--user", "--cd"];

/// The variable handing the integration's directory to [`WSL_START`]:
/// written as Windows names it, it reaches WSL as the Linux path to it
/// (`/mnt/c/…`) through [`WSL_SHARED`]'s `p`.
const WSL_DIR: &str = "TERN_WSL_INTEGRATION";

/// The flag a WSL shell's integration runs with besides the caller's: Tern
/// runs on Windows, so the bash, zsh and fish scripts report the directory
/// as Windows names it (OSC 7 `file:///C:/x` for `/mnt/c/x`, else
/// `file:////wsl.localhost/<distribution>/home/me`).
const WSL_FLAG: &str = "wsl";

/// The variables WSL hands a shell from Windows (`WSLENV`): `u` only into
/// WSL, `p` a path, translated. Absent ones are skipped.
const WSL_SHARED: &[&str] =
	&["KITTY_SHELL_INTEGRATION/u", "TERN_WSL_INTEGRATION/up", "TERN_PROMPT_ENV/u"];

/// What wsl.exe runs (`--exec /bin/sh -c`) in place of the user's login
/// shell: a POSIX `sh` script that starts that shell (its `/etc/passwd`
/// entry, else `$SHELL`) as [`inject`] would on Linux. A bash reads the
/// integration through `ENV` and `--posix` as a login shell, a zsh through
/// `ZDOTDIR` when it has startup files, a fish through `XDG_DATA_DIRS` as a
/// login shell. Any other shell, and a bash, zsh or fish whose integration
/// is unreadable (WSL may not mount the drive), starts as wsl.exe starts
/// it: a login shell (`-l` where the shell takes it), without the
/// integration's variables.
///
/// It runs with no field splitting and no globbing (`IFS=`, `set -f`), so it
/// needs no quotes: it holds no `"`, `\` or line break, which wsl.exe's
/// command line could change.
const WSL_START: &str = concat!(
	"IFS=; set -f; ",
	"d=${TERN_WSL_INTEGRATION-}; unset TERN_WSL_INTEGRATION; ",
	"s=$(getent passwd $(id -un) 2>/dev/null); s=${s##*:}; ",
	"case $s in /*) ;; *) s=${SHELL:-/bin/sh} ;; esac; ",
	"[ -x $s ] || s=/bin/sh; ",
	"n=${s##*/}; ",
	"case $n in ",
	"bash) if [ -r $d/bash/kitty.bash ]; then export ENV=$d/bash/kitty.bash; ",
	"case ${HISTFILE+x} in x) ;; ",
	"*) export HISTFILE=$HOME/.bash_history KITTY_BASH_UNEXPORT_HISTFILE=1 ;; esac; ",
	"exec $s --posix --login; fi ;; ",
	"zsh) h=; for f in .zshrc .zshenv .zprofile .zlogin; ",
	"do [ -e ${ZDOTDIR:-$HOME}/$f ] && h=1; done; ",
	"case $h in 1) if [ -r $d/zsh/.zshenv ]; then ",
	"case ${ZDOTDIR+x} in x) export KITTY_ORIG_ZDOTDIR=$ZDOTDIR ;; esac; ",
	"export ZDOTDIR=$d/zsh; exec $s --login; fi ;; esac ;; ",
	"fish) if [ -r $d/fish/vendor_conf.d/kitty-shell-integration.fish ]; then ",
	"export KITTY_FISH_XDG_DATA_DIR=$d XDG_DATA_DIRS=$d${XDG_DATA_DIRS:+:$XDG_DATA_DIRS}; ",
	"exec $s -l; fi ;; ",
	"esac; ",
	"unset KITTY_SHELL_INTEGRATION TERN_PROMPT_ENV; ",
	"case $n in sh|bash|zsh|dash|ksh|mksh|ash|yash|fish|nu|xonsh|csh|tcsh) exec $s -l ;; esac; ",
	"exec $s",
);

/// What an integrated cmd's `PROMPT` starts with: its directory as OSC 9;9
/// (`$e` is ESC, `$P` the current drive and path), which cmd has no other
/// way to report.
const CMD_PROMPT_CWD: &str = "$e]9;9;$P$e\\";

/// cmd's own prompt, when `PROMPT` sets none.
const CMD_PROMPT: &str = "$P$G";

/// The environment variable holding the integration flags.
const FLAGS: &str = "KITTY_SHELL_INTEGRATION";

/// The integration flags used when the caller has not chosen any.
const DEFAULT_FLAGS: &str = "enabled";

/// The scripts to install, relative to the integration directory.
const SCRIPTS: &[(&str, &str)] = &[
	("zsh/.zshenv", ZSH_ZSHENV),
	("zsh/kitty-integration", ZSH_INTEGRATION),
	("bash/kitty.bash", BASH),
	("fish/vendor_conf.d/kitty-shell-integration.fish", FISH),
	("powershell/kitty-integration.ps1", POWERSHELL),
	("xonsh/tern-integration.xsh", XONSH),
	("nu/tern-integration.nu", NU),
];

/// The shells integration can be injected into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shell {
	/// `zsh`, through `ZDOTDIR`.
	Zsh,
	/// `bash`, through `ENV` and `--posix`.
	Bash,
	/// `fish`, through `XDG_DATA_DIRS`.
	Fish,
	/// `pwsh` (PowerShell 7) or `powershell` (Windows PowerShell 5.1), through
	/// `-NoExit -Command`.
	Pwsh,
	/// `xonsh`, through `--rc`.
	Xonsh,
	/// `nu`, through `-e`.
	Nu,
	/// `cmd`, through `PROMPT`: its directory only.
	Cmd,
	/// `wsl.exe`, through [`WSL_START`]: the bash, zsh or fish it starts.
	Wsl,
}

/// Writes the integration scripts below `dir`, which is also the directory
/// [`inject`] tells each shell to read them from.
///
/// The same directory can hold the terminfo entry: nothing collides. Each
/// script is written through a temporary file and renamed into place, so a
/// shell never reads a half-written script, and a script that is already there
/// and correct is left untouched.
///
/// # Errors
/// When the directories cannot be created or a script cannot be written.
pub(crate) fn install(dir: &Path) -> io::Result<()> {
	let _span = tracing::debug_span!("shell_install", path = %dir.display()).entered();
	for (relative, body) in SCRIPTS {
		write_atomic(&dir.join(relative), body.as_bytes())?;
	}
	Ok(())
}

/// Whether every script [`install`] writes is in `dir`.
pub(crate) fn installed(dir: &Path) -> bool {
	SCRIPTS
		.iter()
		.all(|(relative, _)| dir.join(relative).is_file())
}

/// Rewrites the spawn of `program` so that it reads the integration scripts in
/// `dir`, and reports whether integration applies.
///
/// `args` are the program's arguments, without the program itself; `env` is the
/// environment the program is to be started with, as key/value pairs. Both are
/// modified in place. The caller keeps ownership of the rest of the spawn: it
/// must still start `program` with `args` and `env`, and it must leave the
/// terminal name (`TERM`) and the integration flags alone apart from what is
/// written here.
///
/// Returns `false`, having changed nothing, when the program is not one of the
/// shells, when `KITTY_SHELL_INTEGRATION` is empty or contains `disabled`, or
/// when the shell would not source the integration (a shell reading a script or
/// a command string, a PowerShell with options other than
/// [`POWERSHELL_OPTIONS`], a xonsh with options other than [`XONSH_OPTIONS`]
/// and [`XONSH_VALUED`], a nu with options other than [`NU_OPTIONS`] and
/// [`NU_VALUED`], a cmd with any argument or `no-cwd`, a wsl.exe with
/// options other than [`WSL_VALUED`], or a zsh whose startup files do not
/// exist, which would lose `zsh-newuser-install`).
///
/// The flags in `KITTY_SHELL_INTEGRATION` are the caller's to choose: when the
/// variable is absent it is set to `enabled`. `invalid` means the caller meant
/// the default. The scripts honor `no-prompt-mark`, `no-cwd`, `no-title`,
/// `no-cursor`, `no-bridge`, and `wsl`. A wsl.exe's shell gets [`WSL_FLAG`]
/// too.
pub(crate) fn inject(program: &str, args: &mut Vec<String>, env: &mut Env, dir: &Path) -> bool {
	let Some(shell) = shell_name(program) else {
		return false;
	};
	let Some(mut flags) = effective_flags(env) else {
		return false;
	};
	// Without OSC 133;C the editor would keep the keyboard during a
	// command and mistake its password prompt for the bridge's idle read.
	if flags.split_whitespace().any(|f| f == "no-prompt-mark")
		&& !flags.split_whitespace().any(|f| f == "no-bridge")
	{
		flags.push_str(" no-bridge");
	}
	let applied = match shell {
		Shell::Zsh => inject_zsh(env, dir),
		Shell::Bash => inject_bash(args, env, dir, program.starts_with('-')),
		Shell::Fish => inject_fish(env, dir),
		Shell::Pwsh => inject_powershell(args, env, dir),
		Shell::Xonsh => inject_xonsh(args, dir),
		Shell::Nu => inject_nu(args, dir),
		Shell::Cmd => inject_cmd(args, env, &flags),
		Shell::Wsl => {
			flags.push(' ');
			flags.push_str(WSL_FLAG);
			inject_wsl(args, env, dir)
		},
	};
	if applied {
		env.set(FLAGS, &flags);
	}
	applied
}

/// The shell `program` names, understood as the systems name their shells:
/// the file name, without a leading `-` that marks a login shell.
fn shell_name(program: &str) -> Option<Shell> {
	let name = Path::new(program)
		.file_name()?
		.to_string_lossy()
		.to_ascii_lowercase();
	let name = name.strip_suffix(".exe").unwrap_or(&name);
	let name = name.strip_prefix('-').unwrap_or(name);
	match name {
		"zsh" => Some(Shell::Zsh),
		"bash" => Some(Shell::Bash),
		"fish" => Some(Shell::Fish),
		"pwsh" | "powershell" => Some(Shell::Pwsh),
		"xonsh" => Some(Shell::Xonsh),
		"nu" => Some(Shell::Nu),
		"cmd" => Some(Shell::Cmd),
		"wsl" => Some(Shell::Wsl),
		_ => None,
	}
}

/// The flags the integration should run with, or `None` when it should not run
/// at all.
fn effective_flags(env: &Env) -> Option<String> {
	let Some(value) = env.text(FLAGS) else {
		return Some(DEFAULT_FLAGS.to_owned());
	};
	if value.split_whitespace().any(|flag| flag == "disabled") {
		return None;
	}
	if value.trim().is_empty() {
		return None;
	}
	if value.split_whitespace().any(|flag| flag == "invalid") {
		return Some(DEFAULT_FLAGS.to_owned());
	}
	Some(value.to_owned())
}

/// Points zsh at the shim, keeping the directory zsh would have read.
///
/// zsh is redirected by `ZDOTDIR`, which decides where every startup file is
/// read from, so the original value has to be handed to the shim for it to put
/// back. A zsh with no startup files at all is left alone: redirecting it would
/// suppress the first-run prompt that offers to create them.
fn inject_zsh(env: &mut Env, dir: &Path) -> bool {
	let original = env.text("ZDOTDIR").map(str::to_owned);
	let startup_dir = match &original {
		Some(value) if !value.is_empty() => PathBuf::from(value),
		_ => match env.text("HOME") {
			Some(home) if !home.is_empty() => PathBuf::from(home),
			_ => return false,
		},
	};
	if !has_zsh_startup(&startup_dir) {
		return false;
	}
	if let Some(value) = original {
		env.set("KITTY_ORIG_ZDOTDIR", &value);
	}
	env.set("ZDOTDIR", dir.join("zsh"));
	true
}

/// Whether `dir` holds any of the files zsh reads at startup.
fn has_zsh_startup(dir: &Path) -> bool {
	[".zshrc", ".zshenv", ".zprofile", ".zlogin"]
		.iter()
		.any(|name| dir.join(name).exists())
}

/// Makes bash read the integration instead of its own startup files, and reads
/// those files from the integration.
fn inject_bash(args: &mut Vec<String>, env: &mut Env, dir: &Path, program_login: bool) -> bool {
	let mut flags: Vec<String> = Vec::new();
	let mut rcfile: Option<String> = None;
	let mut posix_env: Option<String> = None;
	let mut remove: Vec<usize> = Vec::new();
	let mut interactive = false;
	let mut login = program_login;
	let mut posix = false;
	let mut options_left = true;
	let mut expecting_value = false;
	let mut reading_file = false;
	let mut file_given = false;

	for (i, arg) in args.iter().enumerate() {
		if reading_file {
			file_given = true;
			break;
		}
		if expecting_value {
			expecting_value = false;
			continue;
		}
		if arg == "-" || arg == "--" {
			reading_file = true;
		} else if arg.len() > 1
			&& !arg.starts_with("--")
			&& (arg.starts_with('-') || arg.starts_with("+O"))
		{
			options_left = false;
			let mut letters = arg.trim_start_matches(['-', '+']).to_owned();
			if let Some(rest) = letters.strip_prefix('O') {
				if rest.is_empty() {
					expecting_value = true;
				}
				letters = rest.to_owned();
			} else if let Some((before, after)) = letters.split_once('O') {
				if after.is_empty() {
					expecting_value = true;
				}
				letters = before.to_owned();
			}
			if letters.contains('c') {
				return false;
			}
			if letters.contains('s') {
				break;
			}
			interactive |= letters.contains('i');
			login |= letters.contains('l');
		} else if arg.starts_with("--") && options_left {
			match arg.as_str() {
				"--posix" => {
					posix = true;
					posix_env = env.text("ENV").map(str::to_owned);
					remove.push(i);
				},
				"--login" => login = true,
				"--norc" => {
					flags.push("no-rc".to_owned());
					remove.push(i);
				},
				"--noprofile" => {
					flags.push("no-profile".to_owned());
					remove.push(i);
				},
				"--rcfile" | "--init-file" if i + 1 < args.len() => {
					expecting_value = true;
					rcfile = args.get(i + 1).cloned();
					remove.push(i);
					remove.push(i + 1);
				},
				_ => {},
			}
		} else {
			file_given = true;
			break;
		}
	}
	if file_given && !interactive {
		return false;
	}

	remove.sort_unstable();
	for index in remove.into_iter().rev() {
		args.remove(index);
	}
	if posix {
		flags.push("posix".to_owned());
		if let Some(value) = posix_env
			&& !value.is_empty()
		{
			env.set("KITTY_BASH_POSIX_ENV", &value);
		}
		env.set("ENV", dir.join("bash").join("kitty.bash"));
		args.insert(0, "--posix".to_owned());
	} else if login {
		env.set("ENV", dir.join("bash").join("kitty.bash"));
		args.insert(0, "--posix".to_owned());
		if env.text("HISTFILE").is_none()
			&& let Some(home) = env.text("HOME")
		{
			env.set("HISTFILE", format!("{home}/.bash_history"));
			env.set("KITTY_BASH_UNEXPORT_HISTFILE", "1");
		}
	} else {
		let script = dir
			.join("bash")
			.join("kitty.bash")
			.to_string_lossy()
			.into_owned();
		args.insert(0, script);
		args.insert(0, "--rcfile".to_owned());
	}
	env.set("KITTY_BASH_INJECT", flags.join(" "));
	if let Some(value) = rcfile {
		env.set("KITTY_BASH_RCFILE", &value);
	}
	true
}

/// Puts the integration on fish's data path, where fish reads
/// `fish/vendor_conf.d` from.
fn inject_fish(env: &mut Env, dir: &Path) -> bool {
	let root = dir.to_string_lossy().into_owned();
	let existing = env.text("XDG_DATA_DIRS").unwrap_or("").to_owned();
	let mut dirs: Vec<&str> = existing
		.split(':')
		.filter(|part| !part.is_empty())
		.collect();
	dirs.insert(0, &root);
	let data_dirs = dirs.join(":");
	env.set("KITTY_FISH_XDG_DATA_DIR", &root);
	env.set("XDG_DATA_DIRS", &data_dirs);
	true
}

/// Has PowerShell run the integration once its profiles have been read, by
/// adding `-NoExit -Command` after the options it was given.
fn inject_powershell(args: &mut Vec<String>, env: &mut Env, dir: &Path) -> bool {
	if !args
		.iter()
		.all(|arg| POWERSHELL_OPTIONS.contains(&arg.to_ascii_lowercase().as_str()))
	{
		return false;
	}
	let script = dir.join("powershell").join("kitty-integration.ps1");
	env.set(POWERSHELL_SCRIPT, script);
	args.extend(["-NoExit".to_owned(), "-Command".to_owned(), POWERSHELL_COMMAND.to_owned()]);
	true
}

/// Has xonsh read the integration as its run control file, by adding
/// `--rc <script>` after the options it was given.
fn inject_xonsh(args: &mut Vec<String>, dir: &Path) -> bool {
	let mut given = args.iter().map(String::as_str);
	while let Some(arg) = given.next() {
		let flags = arg.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
		let known = XONSH_OPTIONS.contains(&arg)
			|| flags
				.is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b == b'i' || b == b'l'))
			|| (arg.starts_with("-D") && arg.len() > 2)
			|| arg.starts_with("--shell-type=")
			|| (XONSH_VALUED.contains(&arg) && given.next().is_some());
		if !known {
			return false;
		}
	}
	let script = dir.join("xonsh").join("tern-integration.xsh");
	args.extend(["--rc".to_owned(), script.to_string_lossy().into_owned()]);
	true
}

/// Has nu source the integration once it has read the user's files, by
/// adding `-e <command>` ([`nu_command`]) after the options it was given.
fn inject_nu(args: &mut Vec<String>, dir: &Path) -> bool {
	let mut given = args.iter().map(String::as_str);
	while let Some(arg) = given.next() {
		let letters = arg.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
		let known = NU_OPTIONS.contains(&arg)
			|| letters
				.is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b == b'i' || b == b'l'))
			|| arg
				.split_once('=')
				.is_some_and(|(option, _)| option.starts_with("--") && NU_VALUED.contains(&option))
			|| (NU_VALUED.contains(&arg) && given.next().is_some());
		if !known {
			return false;
		}
	}
	args.extend(["-e".to_owned(), nu_command(dir)]);
	true
}

/// What nu runs through `-e`: `source` the integration script.
fn nu_command(dir: &Path) -> String {
	let path = dir.join("nu").join("tern-integration.nu");
	format!("source {}", nu_raw_string(&path.to_string_lossy()))
}

/// `text` as a nu raw string (`r#'…'#`), with a `#` more than any run of
/// them after a `'` in it, so nothing in it can end the string.
fn nu_raw_string(text: &str) -> String {
	let longest = text
		.split('\'')
		.skip(1)
		.map(|after| after.bytes().take_while(|&b| b == b'#').count())
		.max()
		.unwrap_or(0);
	let hashes = "#".repeat(longest + 1);
	format!("r{hashes}'{text}'{hashes}")
}

/// Has cmd report its directory before each prompt by putting
/// [`CMD_PROMPT_CWD`] ahead of `PROMPT` ([`CMD_PROMPT`] when it sets none).
fn inject_cmd(args: &[String], env: &mut Env, flags: &str) -> bool {
	if !args.is_empty() || flags.split_whitespace().any(|flag| flag == "no-cwd") {
		return false;
	}
	let prompt = env
		.text("PROMPT")
		.filter(|prompt| !prompt.is_empty())
		.unwrap_or(CMD_PROMPT);
	let prompt = format!("{CMD_PROMPT_CWD}{prompt}");
	env.set("PROMPT", &prompt);
	true
}

/// Has wsl.exe run [`WSL_START`] in place of the user's login shell, which
/// then starts that shell integrated, and hands it the integration's
/// variables and directory through `WSLENV` ([`WSL_SHARED`], after any the
/// environment lists).
fn inject_wsl(args: &mut Vec<String>, env: &mut Env, dir: &Path) -> bool {
	let mut given = args.iter().peekable();
	let mut options: Vec<String> = Vec::with_capacity(args.len() + 5);
	if given.next_if(|arg| *arg == "~").is_some() {
		options.extend(["--cd".to_owned(), "~".to_owned()]);
	}
	while let Some(option) = given.next() {
		if !WSL_VALUED.contains(&option.as_str()) {
			return false;
		}
		let Some(value) = given.next() else {
			return false;
		};
		options.extend([option.clone(), value.clone()]);
	}
	let dir = dir.to_string_lossy();
	let dir = stencil_os::path::legacy_windows(&dir).unwrap_or_else(|| dir.into_owned());
	env.set(WSL_DIR, dir.as_str());
	let shared = WSL_SHARED.join(":");
	let listed = match env.text("WSLENV").filter(|listed| !listed.is_empty()) {
		Some(listed) => format!("{listed}:{shared}"),
		None => shared,
	};
	env.set("WSLENV", &listed);
	options.extend(["--exec", "/bin/sh", "-c", WSL_START].map(str::to_owned));
	*args = options;
	true
}

/// Writes `data` to `path` through a temporary file in the same directory.
fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
	if let Ok(current) = fs::read(path)
		&& current == data
	{
		return Ok(());
	}
	let Some(dir) = path.parent() else {
		return Err(io::Error::new(io::ErrorKind::InvalidInput, "path has no directory"));
	};
	fs::create_dir_all(dir)?;
	let name = path
		.file_name()
		.unwrap_or_default()
		.to_string_lossy()
		.into_owned();
	let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
	let result = fs::write(&tmp, data).and_then(|()| fs::rename(&tmp, path));
	if result.is_err() {
		let _ = fs::remove_file(&tmp);
	}
	result
}

#[cfg(test)]
mod tests {
	use std::time::{Duration, Instant};

	use super::*;
	use crate::{
		Config, Event, PATH_PREPEND_ENV, Prompt, ShellIntegration, SpawnOptions, Terminal, bridge,
	};

	/// A fresh directory, named after the test using it.
	fn scratch(tag: &str) -> PathBuf {
		let dir = std::env::temp_dir().join(format!("stencil-shell-{tag}-{}", std::process::id()));
		let _ = fs::remove_dir_all(&dir);
		dir
	}

	/// A home directory with startup files for zsh/bash.
	fn home(tag: &str, rc: &str) -> PathBuf {
		let home = scratch(tag);
		fs::create_dir_all(&home).expect("create home");
		for name in [rc, ".zshenv", ".zprofile", ".zlogin"] {
			fs::write(home.join(name), "echo MARKER_FROM_RC\n").expect("write rc");
		}
		home
	}

	/// A base environment for `inject()` unit tests.
	fn base_env(home: &Path) -> Env {
		let mut env = Env::new(Some(&[]));
		env.set("PATH", std::env::var_os("PATH").unwrap_or_default());
		#[cfg(target_os = "macos")]
		env.set("TMPDIR", home);
		env.set("HOME", home);
		env.set("TERM", "xterm-kitty");
		env
	}

	fn which(name: &str) -> Option<String> {
		stencil_os::path::which(name, &std::env::var_os("PATH")?, None)
			.map(|p| p.to_string_lossy().into_owned())
	}

	fn screen_text(term: &Terminal) -> String {
		(0..term.screen().rows())
			.map(|row| {
				term
					.screen()
					.runs(row)
					.into_iter()
					.map(|run| run.text)
					.collect::<String>()
			})
			.collect::<Vec<_>>()
			.join("\n")
	}

	fn pump_until(
		term: &mut Terminal,
		timeout: Duration,
		mut f: impl FnMut(&mut Terminal, &mut Vec<Event>) -> bool,
	) -> bool {
		let deadline = Instant::now() + timeout;
		let mut events = Vec::new();
		loop {
			term.pump();
			events.extend(term.events());
			if f(term, &mut events) {
				return true;
			}
			if Instant::now() >= deadline {
				return false;
			}
			std::thread::sleep(Duration::from_millis(15));
		}
	}

	fn wait_ready(term: &mut Terminal) -> bridge::BridgeReady {
		let mut found = None;
		let ok = pump_until(term, Duration::from_secs(15), |_term, events| {
			for ev in events.drain(..) {
				if let Event::BridgeReady(r) = ev {
					found = Some(r);
					return true;
				}
			}
			false
		});
		assert!(ok, "timed out waiting for BridgeReady:\n{}", screen_text(term));
		found.unwrap()
	}

	// -----------------------------------------------------------------------
	// inject() unit tests
	// -----------------------------------------------------------------------

	#[test]
	fn inject_recognizes_the_shells_and_nothing_else() {
		let dir = scratch("recognize");
		let home = home("recognize-home", ".zshrc");
		for program in [
			"/bin/zsh",
			"-/bin/bash",
			"fish",
			"/usr/local/bin/ZSH.EXE",
			"/usr/local/bin/pwsh",
			"pwsh.exe",
			"PowerShell.EXE",
			"-pwsh",
			"/usr/local/bin/xonsh",
			"XONSH.EXE",
			"/opt/homebrew/bin/nu",
			"NU.EXE",
			"wsl.exe",
			"WSL",
			"cmd.exe",
		] {
			let mut env = base_env(&home);
			let mut args = Vec::new();
			assert!(inject(program, &mut args, &mut env, &dir), "{program}");
		}
		for program in [
			"/bin/sh",
			"dash",
			"python3",
			"",
			"zshenv",
			"pwsh-preview",
			"powershell_ise",
			"wslhost.exe",
			"xonsh-cat",
			"nuxt",
		] {
			let mut env = base_env(&home);
			let mut args = Vec::new();
			assert!(!inject(program, &mut args, &mut env, &dir), "{program}");
		}
		let _ = fs::remove_dir_all(&home);
	}

	#[test]
	fn inject_zsh_bash_fish_pwsh_xonsh_nu_cmd_and_flags() {
		let dir = scratch("inject-all");
		let home = home("inject-all-home", ".zshrc");

		// Zsh preserves ZDOTDIR and skips when no startup files exist.
		let mut env = base_env(&home);
		env.set("ZDOTDIR", &home);
		let mut args = Vec::new();
		assert!(inject("zsh", &mut args, &mut env, &dir));
		assert_eq!(env.text("KITTY_ORIG_ZDOTDIR"), Some(home.to_string_lossy().as_ref()));
		assert_eq!(env.text("ZDOTDIR"), Some(dir.join("zsh").to_string_lossy().as_ref()));

		let empty = scratch("empty-zsh-home");
		fs::create_dir_all(&empty).unwrap();
		let mut env = base_env(&empty);
		assert!(!inject("zsh", &mut Vec::new(), &mut env, &dir));
		let _ = fs::remove_dir_all(&empty);

		// Bash non-login uses --rcfile; login uses --posix + ENV; -c is skipped.
		let mut env = base_env(&home);
		let mut args = Vec::new();
		assert!(inject("bash", &mut args, &mut env, &dir));
		assert_eq!(args[0], "--rcfile");
		assert!(args[1].ends_with("kitty.bash"));

		let mut env = base_env(&home);
		let mut args = vec!["-l".to_owned()];
		assert!(inject("bash", &mut args, &mut env, &dir));
		assert_eq!(args[0], "--posix");
		assert!(env.text("ENV").unwrap().ends_with("kitty.bash"));

		let mut env = base_env(&home);
		let mut args = vec!["-c".to_owned(), "echo hi".to_owned()];
		assert!(!inject("bash", &mut args, &mut env, &dir));

		// Fish prepends to XDG_DATA_DIRS.
		let mut env = base_env(&home);
		env.set("XDG_DATA_DIRS", "/usr/share");
		assert!(inject("fish", &mut Vec::new(), &mut env, &dir));
		assert_eq!(env.text("KITTY_FISH_XDG_DATA_DIR"), Some(dir.to_string_lossy().as_ref()));
		assert_eq!(env.text("XDG_DATA_DIRS"), Some(format!("{}:/usr/share", dir.display()).as_str()));

		// PowerShell appends -NoExit -Command; skips unknown options.
		let mut env = base_env(&home);
		let mut args = vec!["-NoLogo".to_owned()];
		assert!(inject("pwsh", &mut args, &mut env, &dir));
		assert_eq!(&args[1..], ["-NoExit", "-Command", POWERSHELL_COMMAND]);
		let mut env = base_env(&home);
		assert!(!inject("pwsh", &mut vec!["-Command".to_owned(), "1".to_owned()], &mut env, &dir));

		// Xonsh appends --rc; skips -c.
		let mut env = base_env(&home);
		let mut args = vec!["-l".to_owned()];
		assert!(inject("xonsh", &mut args, &mut env, &dir));
		assert_eq!(args[1], "--rc");
		assert!(args[2].ends_with("tern-integration.xsh"));

		// Nu sources ONLY tern-integration.nu (no ssh.nu / acp.nu).
		let mut env = base_env(&home);
		let mut args = vec!["-l".to_owned()];
		assert!(inject("nu", &mut args, &mut env, &dir));
		assert_eq!(args[1], "-e");
		assert!(args[2].contains("tern-integration.nu"));
		assert!(!args[2].contains("ssh.nu"));
		assert!(!args[2].contains("acp.nu"));

		// Cmd prepends OSC 9;9 to PROMPT; skips no-cwd or args.
		let mut env = base_env(&home);
		assert!(inject("cmd.exe", &mut Vec::new(), &mut env, &dir));
		assert_eq!(env.text("PROMPT"), Some("$e]9;9;$P$e\\$P$G"));
		let mut env = base_env(&home);
		env.set(FLAGS, "no-cwd");
		assert!(!inject("cmd.exe", &mut Vec::new(), &mut env, &dir));

		// Feature flags: disabled / empty skip; invalid defaults to enabled.
		for val in ["disabled", "enabled disabled", "  "] {
			let mut env = base_env(&home);
			env.set(FLAGS, val);
			assert!(!inject("zsh", &mut Vec::new(), &mut env, &dir), "{val:?}");
		}
		let mut env = base_env(&home);
		env.set(FLAGS, "invalid");
		assert!(inject("zsh", &mut Vec::new(), &mut env, &dir));
		assert_eq!(env.text(FLAGS), Some("enabled"));

		let _ = fs::remove_dir_all(&home);
	}

	#[test]
	fn wsl_injection_and_install_scripts() {
		let dir = scratch("wsl-and-install");
		assert_eq!(
			WSL_SHARED.join(":"),
			"KITTY_SHELL_INTEGRATION/u:TERN_WSL_INTEGRATION/up:TERN_PROMPT_ENV/u"
		);
		assert!(!WSL_START.contains(['"', '\\', '\n']), "{WSL_START}");
		assert!(!WSL_START.contains("TERN_PROMPT_COLUMNS"));
		assert!(!WSL_START.contains("TERN_PROMPT_FILE"));

		let mut env = Env::new(Some(&[(FLAGS.into(), "no-title".into())]));
		let mut args = vec!["~".to_owned(), "-d".to_owned(), "Ubuntu".to_owned()];
		assert!(inject("wsl.exe", &mut args, &mut env, &dir));
		assert_eq!(env.text(FLAGS), Some("no-title wsl"));
		assert_eq!(args[..4], ["--cd", "~", "-d", "Ubuntu"]);
		assert_eq!(args[4..], ["--exec", "/bin/sh", "-c", WSL_START]);

		// Install writes all 7 scripts and installed() verifies them.
		assert!(!installed(&dir));
		install(&dir).expect("install scripts");
		assert!(installed(&dir));
		assert_eq!(SCRIPTS.len(), 7);
		let _ = fs::remove_dir_all(&dir);
	}

	// -----------------------------------------------------------------------
	// Real PTY tests: bridge mode + raw fallback mode
	// -----------------------------------------------------------------------

	#[cfg(unix)]
	fn spawn_shell_pty(
		program: &str,
		args: &[&str],
		home: &Path,
		integration: ShellIntegration,
		extra_env: &[(String, String)],
	) -> Terminal {
		let home_str = home.to_string_lossy().into_owned();
		let mut base = vec![
			("PATH".to_owned(), std::env::var("PATH").unwrap_or_default()),
			("HOME".to_owned(), home_str.clone()),
			("ZDOTDIR".to_owned(), home_str.clone()),
			("LANG".to_owned(), "en_US.UTF-8".to_owned()),
			("XDG_CONFIG_HOME".to_owned(), format!("{home_str}/.config")),
			("XDG_DATA_HOME".to_owned(), format!("{home_str}/.local/share")),
			("XDG_CACHE_HOME".to_owned(), format!("{home_str}/.cache")),
			("BASH_SILENCE_DEPRECATION_WARNING".to_owned(), "1".to_owned()),
		];
		#[cfg(target_os = "macos")]
		base.push(("TMPDIR".to_owned(), home_str));
		Terminal::spawn_with(
			SpawnOptions {
				program,
				args,
				launcher: &[],
				cwd: home,
				cols: 120,
				rows: 30,
				config: Config::default(),
				shell_integration: integration,
				base_env: Some(&base),
				env: extra_env,
				resume: false,
			},
			stencil_thread::Wake::Noop,
		)
		.expect("spawn shell")
	}

	#[cfg(unix)]
	fn test_bridge_lifecycle(
		tag: &str,
		program: &str,
		args: &[&str],
		shell_id: &str,
		rc_rel: &str,
		rc_body: &str,
	) {
		let home = scratch(tag);
		fs::create_dir_all(&home).unwrap();
		let rc_path = home.join(rc_rel);
		if let Some(p) = rc_path.parent() {
			fs::create_dir_all(p).unwrap();
		}
		fs::write(&rc_path, rc_body).unwrap();
		fs::write(home.join("alpha_file.txt"), "hi").unwrap();
		fs::create_dir_all(home.join("alpha_dir")).unwrap();

		let first_bin = home.join("custom bin");
		fs::create_dir_all(&first_bin).unwrap();
		let extra = vec![
			("TERN_PROMPT_ENV".to_owned(), "TERN_TEST_VAR".to_owned()),
			("TERN_TEST_VAR".to_owned(), "hello_env".to_owned()),
			(PATH_PREPEND_ENV.to_owned(), first_bin.to_string_lossy().into_owned()),
		];

		let mut term = spawn_shell_pty(program, args, &home, ShellIntegration::Enabled, &extra);

		// 1. Initial BridgeReady with aliases, wrappers, env, uid, cwd.
		let r1 = wait_ready(&mut term);
		assert_eq!(r1.v, 1);
		assert_eq!(r1.shell, shell_id);
		assert_eq!(r1.status, 0);
		assert!(r1.uid.is_some());
		assert_eq!(r1.env.get("TERN_TEST_VAR").map(String::as_str), Some("hello_env"));
		let aliases = r1.aliases.as_ref().expect("aliases sent on first turn");
		assert_eq!(aliases.get("myalias").map(String::as_str), Some("echo FROM_ALIAS"));
		let wrappers = r1.wrappers.as_ref().expect("wrappers sent on first turn");
		assert!(
			wrappers
				.get("mywrap")
				.is_some_and(|b| b.contains("FROM_WRAP")),
			"{shell_id}: wrappers={wrappers:?}"
		);
		assert!(term.screen().bridge_active());
		assert!(term.screen().bridge_ready());
		assert!(!term.password_input(), "{shell_id}: lock at the native prompt");

		// 2. Completion query (\x1eC): emits BridgeCompletion without
		//    CommandStarted.
		term.write(&bridge::encode_complete(77, 10, "ls alpha_f"));
		let mut comp = None;
		let mut saw_started = false;
		let ok = pump_until(&mut term, Duration::from_secs(10), |_term, events| {
			for ev in events.drain(..) {
				match ev {
					Event::BridgeCompletion(c) => {
						comp = Some(c);
						return true;
					},
					Event::CommandStarted { .. } => saw_started = true,
					_ => {},
				}
			}
			false
		});
		assert!(ok, "{shell_id}: timed out waiting for BridgeCompletion");
		assert!(!saw_started, "{shell_id}: completion must not emit CommandStarted");
		let comp = comp.unwrap();
		assert_eq!(comp.id, 77);
		assert!(
			comp.items.iter().any(|i| i.word.contains("alpha_file.txt")),
			"{shell_id}: items={:?}",
			comp.items
		);

		// 3. Run (\x1eR) with history_line != exec_line and no_aliases=true:
		//    history_line is reported in CommandStarted (redacted), exec_line
		//    runs, and alias is NOT expanded when no_aliases=true.
		term.write(&bridge::encode_run("REDACTED_HIST", "echo EXEC_RAN_OK; false", true, true));
		let mut started_cmd = None;
		let mut finished_code = None;
		let mut ready_after = None;
		let ok = pump_until(&mut term, Duration::from_secs(10), |_term, events| {
			for ev in events.drain(..) {
				match ev {
					Event::CommandStarted { cmdline } => started_cmd = Some(cmdline),
					Event::CommandFinished { exit_status } => finished_code = Some(exit_status),
					Event::BridgeReady(r) => {
						ready_after = Some(r);
						return true;
					},
					_ => {},
				}
			}
			false
		});
		assert!(ok, "{shell_id}: timed out waiting for command + BridgeReady");
		assert_eq!(started_cmd.as_deref(), Some("REDACTED_HIST"));
		assert_eq!(finished_code, Some(1));
		let r2 = ready_after.unwrap();
		assert_eq!(r2.status, 1);
		// Unchanged aliases & wrappers are omitted on turn 2!
		assert!(r2.aliases.is_none(), "{shell_id}: unchanged aliases should be omitted");
		assert!(r2.wrappers.is_none(), "{shell_id}: unchanged wrappers should be omitted");
		let txt = screen_text(&term);
		assert!(txt.contains("EXEC_RAN_OK"), "{shell_id}: {txt}");

		// 4. Verify TERN_PATH_PREPEND is first on PATH and unset in child env,
		//    plus plain (non-\x1e) line execution works seamlessly!
		term.write(b"sh -c 'printf \"P=%s E=%s\\n\" \"$PATH\" \"${TERN_PATH_PREPEND:-UNSET}\"'\r");
		let r3 = wait_ready(&mut term);
		assert_eq!(r3.status, 0);
		let txt = screen_text(&term);
		let want_prefix = format!("P={}:", first_bin.display());
		assert!(txt.contains(&want_prefix), "{shell_id}: expected {want_prefix:?} in:\n{txt}");
		assert!(txt.contains("E=UNSET"), "{shell_id}: TERN_PATH_PREPEND leaked:\n{txt}");

		// A command's hidden read, unlike the bridge's own, needs protection.
		let read = "sh -c 'stty -echo; read x; stty echo'";
		term.write(&bridge::encode_run(read, read, false, false));
		let asked = pump_until(&mut term, Duration::from_secs(10), |term, _| term.password_input());
		assert!(asked, "{shell_id}: missed the command's hidden read");
		term.write(b"secret\r");
		assert_eq!(wait_ready(&mut term).status, 0);
		assert!(!term.password_input(), "{shell_id}: lock after the command ended");

		// 5. Test no_aliases=true vs no_aliases=false on zsh/bash.
		if shell_id != "fish" {
			// With no_aliases=false, `myalias` expands to `echo FROM_ALIAS`.
			term.write(&bridge::encode_run("myalias", "myalias", false, false));
			let r4 = wait_ready(&mut term);
			assert_eq!(r4.status, 0);
			assert!(screen_text(&term).contains("FROM_ALIAS"), "{shell_id}: alias did not expand");

			// With no_aliases=true, `myalias` is NOT expanded (command not found
			// -> non-zero).
			term.write(&bridge::encode_run("myalias", "myalias", true, true));
			let r5 = wait_ready(&mut term);
			assert_ne!(r5.status, 0, "{shell_id}: alias should not expand with no_aliases=true");
		}

		// 6. Exit bridge cleanly into raw mode (\x1eE), then run a command and
		//    exit.
		term.write(&bridge::encode_raw());
		let raw_ok = pump_until(&mut term, Duration::from_secs(10), |term, _events| {
			!term.screen().bridge_ready()
				&& (0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
		});
		assert!(raw_ok, "{shell_id}: failed to transition to raw mode:\n{}", screen_text(&term));
		term.write(b"echo IN_RAW_NOW\r");
		let ran_raw = pump_until(&mut term, Duration::from_secs(10), |term, _events| {
			screen_text(term).contains("IN_RAW_NOW")
		});
		assert!(ran_raw, "{shell_id}: raw mode command failed:\n{}", screen_text(&term));

		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	fn test_raw_fallback(tag: &str, program: &str, args: &[&str], rc_rel: &str, rc_body: &str) {
		let home = scratch(tag);
		fs::create_dir_all(&home).unwrap();
		let rc_path = home.join(rc_rel);
		if let Some(p) = rc_path.parent() {
			fs::create_dir_all(p).unwrap();
		}
		fs::write(&rc_path, rc_body).unwrap();

		let mut term =
			spawn_shell_pty(program, args, &home, ShellIntegration::Flags("no-bridge".to_owned()), &[
			]);
		let prompted = pump_until(&mut term, Duration::from_secs(15), |term, _events| {
			(0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
				&& term.screen().cwd().is_some()
		});
		assert!(prompted, "{tag}: no raw prompt:\n{}", screen_text(&term));
		assert!(!term.screen().bridge_active(), "{tag}: no-bridge must not activate bridge");

		term.write(b"echo RAW_FALLBACK_OK; false\r");
		let mut saw_started = false;
		let mut exit_code = None;
		let ok = pump_until(&mut term, Duration::from_secs(10), |term, events| {
			for ev in events.drain(..) {
				match ev {
					Event::CommandStarted { .. } => saw_started = true,
					Event::CommandFinished { exit_status } => exit_code = Some(exit_status),
					_ => {},
				}
			}
			saw_started && exit_code.is_some() && screen_text(term).contains("RAW_FALLBACK_OK")
		});
		assert!(ok, "{tag}: raw fallback marks missing:\n{}", screen_text(&term));
		assert_eq!(exit_code, Some(1));
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn no_prompt_marks_leaves_hidden_reads_to_the_shell() {
		let Some(bash) = which("bash") else {
			return;
		};
		let home = home("bash-no-marks", ".bashrc");
		let mut term = spawn_shell_pty(
			&bash,
			&[],
			&home,
			ShellIntegration::Flags("no-prompt-mark".to_owned()),
			&[],
		);
		term.write(b"read -rs -p HIDDEN value\r");
		assert!(pump_until(&mut term, Duration::from_secs(10), |term, _| {
			screen_text(term).contains("HIDDEN") && term.password_input()
		}));
		term.write(b"answer\r");
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn zsh_bridge_and_raw_fallback() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		let rc = "alias myalias='echo FROM_ALIAS'\nmywrap() { echo FROM_WRAP \"$@\"; }\n";
		test_bridge_lifecycle("zsh-bridge", "/bin/zsh", &["-i"], "zsh", ".zshrc", rc);
		test_raw_fallback("zsh-raw", "/bin/zsh", &["-i"], ".zshrc", "PS1='$ '\n");
	}

	#[cfg(unix)]
	#[test]
	fn bash_bridge_and_raw_fallback() {
		let Some(bash) = which("bash") else {
			return;
		};
		let rc = "alias myalias='echo FROM_ALIAS'\nmywrap() { echo FROM_WRAP \"$@\"; }\n";
		test_bridge_lifecycle("bash-bridge", &bash, &[], "bash", ".bashrc", rc);
		test_raw_fallback("bash-raw", &bash, &[], ".bashrc", "PS1='$ '\n");
	}

	#[cfg(unix)]
	#[test]
	fn fish_bridge_and_raw_fallback() {
		let Some(fish) = which("fish") else {
			return;
		};
		let rc = "alias myalias 'echo FROM_ALIAS'\nfunction mywrap; echo FROM_WRAP $argv; end\n";
		test_bridge_lifecycle("fish-bridge", &fish, &["-i"], "fish", ".config/fish/config.fish", rc);
		test_raw_fallback("fish-raw", &fish, &["-i"], ".config/fish/config.fish", "");
	}

	#[cfg(unix)]
	#[test]
	fn pwsh_nu_and_xonsh_bridge_smoke() {
		if let Some(pwsh) = which("pwsh") {
			let home = scratch("pwsh-bridge");
			fs::create_dir_all(&home).unwrap();
			let mut term = spawn_shell_pty(
				&pwsh,
				&["-NoLogo", "-NoProfile"],
				&home,
				ShellIntegration::Enabled,
				&[],
			);
			let r1 = wait_ready(&mut term);
			assert_eq!(r1.shell, "pwsh");
			assert_eq!(r1.status, 0);
			term.write(&bridge::encode_run("HIST_PWSH", "Write-Output PWSH_BRIDGE_OK", false, true));
			let r2 = wait_ready(&mut term);
			assert_eq!(r2.status, 0);
			assert!(screen_text(&term).contains("PWSH_BRIDGE_OK"), "pwsh: {}", screen_text(&term));
			term.write(&bridge::encode_complete(5, 8, "Get-Chil"));
			let got_c = pump_until(&mut term, Duration::from_secs(10), |_t, events| {
				events
					.drain(..)
					.any(|e| matches!(e, Event::BridgeCompletion(c) if c.id == 5 && !c.items.is_empty()))
			});
			assert!(got_c, "pwsh completion failed");
			let _ = fs::remove_dir_all(&home);
		}

		if let Some(nu) = which("nu") {
			let home = scratch("nu-bridge");
			fs::create_dir_all(&home).unwrap();
			let mut term = spawn_shell_pty(&nu, &["-n", "-i"], &home, ShellIntegration::Enabled, &[]);
			let r1 = wait_ready(&mut term);
			assert_eq!(r1.shell, "nu");
			assert_eq!(r1.status, 0);
			let _ = fs::remove_dir_all(&home);
		}

		if let Some(xonsh) = which("xonsh") {
			let home = scratch("xonsh-bridge");
			fs::create_dir_all(&home).unwrap();
			let mut term = spawn_shell_pty(&xonsh, &[], &home, ShellIntegration::Enabled, &[]);
			let r1 = wait_ready(&mut term);
			assert_eq!(r1.shell, "xonsh");
			assert_eq!(r1.status, 0);
			term.write(&bridge::encode_run("HIST_XSH", "print('XONSH_BRIDGE_OK')", false, true));
			let r2 = wait_ready(&mut term);
			assert_eq!(r2.status, 0);
			assert!(screen_text(&term).contains("XONSH_BRIDGE_OK"), "xonsh: {}", screen_text(&term));
			let _ = fs::remove_dir_all(&home);
		}
	}

	#[test]
	fn screen_tracks_bridge_active_and_ready_state() {
		let mut screen = crate::Screen::new(80, 24);
		assert!(!screen.bridge_active());
		assert!(!screen.bridge_ready());

		// Alt screen ignores tbr; APCs.
		screen.feed(b"\x1b[?1049h\x1b_tbr;r;{\"v\":1,\"shell\":\"zsh\",\"cwd\":\"/tmp\",\"status\":0}\x1b\\\x1b[?1049l");
		assert!(!screen.bridge_active());
		assert!(!screen.bridge_ready());
		assert!(screen.take_events().is_empty());

		// Main screen accepts tbr;r; and sets both flags.
		screen.feed(b"\x1b_tbr;r;{\"v\":1,\"shell\":\"zsh\",\"cwd\":\"/tmp\",\"status\":0}\x1b\\");
		assert!(screen.bridge_active());
		assert!(screen.bridge_ready());
		assert!(matches!(screen.take_events().as_slice(), [Event::BridgeReady(_)]));

		// tbr;c; emits BridgeCompletion while keeping bridge_ready true.
		screen.feed(b"\x1b_tbr;c;{\"id\":3,\"items\":[{\"w\":\"foo\"}]}\x1b\\");
		assert!(screen.bridge_ready());
		assert!(matches!(screen.take_events().as_slice(), [Event::BridgeCompletion(c)] if c.id == 3));

		// OSC 133;C clears bridge_ready while keeping bridge_active true.
		screen.feed(b"\x1b]133;C;cmdline_url=ls\x07");
		assert!(screen.bridge_active());
		assert!(!screen.bridge_ready());
	}
}
