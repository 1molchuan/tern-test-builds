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
/// Zsh's completion collector for the native editor and shell-owned ZLE.
const ZSH_COMPLETE: &str = include_str!("../shell/zsh/tern-complete");
const BASH_COMPLETE: &str = include_str!("../shell/bash/tern-complete.bash");
const FISH_COMPLETE: &str = include_str!("../shell/fish/tern-complete.fish");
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
	("zsh/tern-complete", ZSH_COMPLETE),
	("bash/kitty.bash", BASH),
	("bash/tern-complete.bash", BASH_COMPLETE),
	("fish/vendor_conf.d/kitty-shell-integration.fish", FISH),
	("fish/tern-complete.fish", FISH_COMPLETE),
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

/// The name of the directory holding this build's scripts: a hash of their
/// paths and contents, so that Tern builds with different scripts (a daemon
/// left running across an update) never overwrite each other's.
pub(crate) fn version() -> String {
	// FNV-1a: stable across builds and platforms, unlike `DefaultHasher`.
	let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
	for (relative, body) in SCRIPTS {
		for byte in relative.bytes().chain([0]).chain(body.bytes()).chain([0]) {
			hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
		}
	}
	format!("{hash:016x}")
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
	// The native prompt is drawn from the prompt and command marks:
	// without them the shell keeps its own prompt.
	if flags.split_whitespace().any(|f| f == "no-prompt-mark")
		&& !flags.split_whitespace().any(|f| f == "no-bridge")
	{
		flags.push_str(" no-bridge");
	}
	let applied = match shell {
		Shell::Zsh => inject_zsh(env, dir),
		Shell::Bash => inject_bash(args, env, dir, program.starts_with('-')),
		Shell::Fish => inject_fish(args, env, dir),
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
/// `fish/vendor_conf.d` from, and turns off fish 4's own OSC 133 marks
/// (`mark-prompt`), which would mark the command Tern ran instead of the one
/// typed, and twice. Older fish ignores the unknown feature.
fn inject_fish(args: &mut Vec<String>, env: &mut Env, dir: &Path) -> bool {
	args.insert(0, String::from("--features=no-mark-prompt"));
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

/// Whether nu is 0.111 or later, which the integration script needs (`input
/// listen --timeout`), as a nu constant expression.
const NU_CURRENT: &str = "((version).major > 0 or (version).minor >= 111)";

/// What a nu older than [`NU_CURRENT`] runs in place of the integration: its
/// own prompt with nu's own marks, cwd and title reports, the flags heeded
/// and `TERN_PATH_PREPEND` applied as the integration does.
const NU_LEGACY: &str = r#"if not $NU_CURRENT {
	let f = ($env.KITTY_SHELL_INTEGRATION? | default "" | split row " " | where $it != "")
	let first = ($env.TERN_PATH_PREPEND? | default "" | split row (char esep) | where $it != "" | uniq)
	hide-env -i KITTY_SHELL_INTEGRATION TERN_PROMPT_COLUMNS TERN_PROMPT_ENV TERN_PROMPT_FILE TERN_PATH_PREPEND TERN_RESUME_FILE
	if ($f | is-not-empty) and ("disabled" not-in $f) {
		if ($first | is-not-empty) { $env.PATH = ($first | append ($env.PATH | where $it not-in $first)) }
		if "no-prompt-mark" not-in $f { $env.config.shell_integration.osc133 = true }
		if "no-cwd" not-in $f { $env.config.shell_integration.osc7 = true }
		if "no-title" not-in $f { $env.config.shell_integration.osc2 = true }
	}
}"#;

/// What nu runs through `-e`: `source` the integration script, or on a nu
/// older than [`NU_CURRENT`], [`NU_LEGACY`]. nu parses a sourced file whole
/// before running anything, so an older one must not source the script at
/// all: the path is a constant it picks (`null` sources nothing).
fn nu_command(dir: &Path) -> String {
	let path = dir.join("nu").join("tern-integration.nu");
	format!(
		"{}\nsource (if {NU_CURRENT} {{ {} }} else {{ null }})",
		NU_LEGACY.replace("$NU_CURRENT", NU_CURRENT),
		nu_raw_string(&path.to_string_lossy())
	)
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

		assert!(!installed(&dir));
		install(&dir).expect("install scripts");
		assert!(installed(&dir));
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

	/// Pumps until `count` ready reports arrived and the editor reads keys
	/// again: the commands started meanwhile and the last report.
	fn prompts(term: &mut Terminal, count: usize) -> (Vec<String>, bridge::BridgeReady) {
		let mut started = Vec::new();
		let mut ready = Vec::new();
		let ok = pump_until(term, Duration::from_secs(15), |term, events| {
			for event in events.drain(..) {
				match event {
					Event::CommandStarted { cmdline } => started.push(cmdline),
					Event::BridgeReady(report) => ready.push(report),
					_ => {},
				}
			}
			ready.len() >= count && term.screen().bridge_ready()
		});
		assert!(
			ok,
			"timed out waiting for {count} prompts (got {}, started {started:?}):\n{}",
			ready.len(),
			screen_text(term)
		);
		(started, ready.pop().unwrap())
	}

	fn next_prompt(term: &mut Terminal) -> (Vec<String>, bridge::BridgeReady) {
		prompts(term, 1)
	}

	/// Types `line` and Enter like a user, and waits for the next prompt.
	fn submit(term: &mut Terminal, line: &str) -> (Vec<String>, bridge::BridgeReady) {
		term.write(line.as_bytes());
		term.write(b"\r");
		next_prompt(term)
	}

	fn row_text(term: &Terminal, row: u16) -> String {
		term
			.screen()
			.runs(row)
			.into_iter()
			.map(|run| run.text)
			.collect()
	}

	/// The editor's input row sits right under a header naming `dir`.
	fn header_above_input(term: &Terminal, dir: &str) -> bool {
		term
			.screen()
			.input_start()
			.is_some_and(|(row, col)| col == 3 && row > 0 && row_text(term, row - 1).contains(dir))
	}

	/// The native prompt end to end in a real shell, driven by keys as a
	/// user types them; the terminal answers each accepted line itself.
	/// `{home}` in `args` stands for the shell's home directory.
	#[cfg(unix)]
	fn test_line_lifecycle(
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
		let first_bin = home.join("custom bin");
		fs::create_dir_all(&first_bin).unwrap();
		let acp_args = home.join("acp_args");
		let fake_tern = home.join("fake-tern");
		fs::write(
			&fake_tern,
			format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >>'{}'\necho ACP_RAN\n", acp_args.display()),
		)
		.unwrap();
		{
			use std::os::unix::fs::PermissionsExt;
			fs::set_permissions(&fake_tern, fs::Permissions::from_mode(0o755)).unwrap();
		}
		let dir = home.file_name().unwrap().to_string_lossy().into_owned();
		let home_str = home.to_string_lossy().into_owned();
		let args: Vec<String> = args
			.iter()
			.map(|arg| arg.replace("{home}", &home_str))
			.collect();
		let args: Vec<&str> = args.iter().map(String::as_str).collect();
		let extra = vec![
			("TERN_PROMPT_ENV".to_owned(), "TERN_TEST_VAR".to_owned()),
			("TERN_TEST_VAR".to_owned(), "hello_env".to_owned()),
			(PATH_PREPEND_ENV.to_owned(), first_bin.to_string_lossy().into_owned()),
		];
		let mut term = spawn_shell_pty(program, &args, &home, ShellIntegration::Enabled, &extra);

		// The first report carries the shell's state and full tables; the
		// header goes above the editor's input row.
		let (started, r1) = next_prompt(&mut term);
		assert!(started.is_empty(), "{shell_id}: {started:?}");
		assert_eq!(r1.v, 2);
		assert_eq!(r1.shell, shell_id);
		assert_eq!(r1.status, 0);
		assert!(r1.uid.is_some(), "{shell_id}: no uid");
		assert_eq!(r1.env.get("TERN_TEST_VAR").map(String::as_str), Some("hello_env"));
		let aliases = r1.aliases.as_ref().expect("aliases sent on first prompt");
		assert!(
			aliases
				.get("myalias")
				.is_some_and(|body| body.contains("FROM_ALIAS")),
			"{shell_id}: aliases={aliases:?}"
		);
		if rc_body.contains("mywrap") {
			let wrappers = r1.wrappers.as_ref().expect("wrappers sent on first prompt");
			assert!(
				wrappers
					.get("mywrap")
					.is_some_and(|b| b.contains("FROM_WRAP")),
				"{shell_id}: wrappers={wrappers:?}"
			);
		}
		assert!(term.screen().bridge_active() && term.screen().bridge_ready());
		assert!(header_above_input(&term, &dir), "{shell_id}: no header:\n{}", screen_text(&term));
		assert!(!term.password_input(), "{shell_id}: lock at the native prompt");

		// A clear redraws the prompt under a fresh header.
		term.clear();
		assert!(
			pump_until(&mut term, Duration::from_secs(5), |term, _| {
				term.screen().bridge_ready()
					&& term.screen().input_start() == Some((1, 3))
					&& header_above_input(term, &dir)
			}),
			"{shell_id}: clear lost the header:\n{}",
			screen_text(&term)
		);

		// A plain line runs as typed; TERN_PATH_PREPEND is first on PATH and
		// gone from the environment.
		#[expect(
			clippy::literal_string_with_formatting_args,
			reason = "a shell parameter expansion, not a format argument"
		)]
		// E first: a long PATH wraps.
		let line = r#"sh -c 'printf "E=%s P=%s\n" "${TERN_PATH_PREPEND:-UNSET}" "$PATH"'"#;
		let (started, r2) = submit(&mut term, line);
		assert_eq!(started, [line], "{shell_id}");
		assert_eq!(r2.status, 0, "{shell_id}");
		assert!(r2.aliases.is_none(), "{shell_id}: unchanged aliases should be omitted");
		assert!(r2.wrappers.is_none(), "{shell_id}: unchanged wrappers should be omitted");
		let txt = screen_text(&term);
		let want_prefix = format!("P={}:", first_bin.display());
		assert!(txt.contains(&want_prefix), "{shell_id}: expected {want_prefix:?} in:\n{txt}");
		assert!(txt.contains("E=UNSET"), "{shell_id}: TERN_PATH_PREPEND leaked:\n{txt}");
		// The next prompt compacted the submitted frame to a chevron.
		assert!(txt.contains(&format!("❯  {line}")), "{shell_id}: lost the command:\n{txt}");

		// Aliases expand as the shell's own.
		let (started, r3) = submit(&mut term, "myalias");
		assert_eq!(started, ["myalias"], "{shell_id}");
		assert_eq!(r3.status, 0, "{shell_id}");
		assert!(
			screen_text(&term).lines().any(|l| l.trim() == "FROM_ALIAS"),
			"{shell_id}: alias did not expand:\n{}",
			screen_text(&term)
		);

		// A rewritten line runs Tern's command, but the screen, the start
		// mark and the shell's history keep what was typed.
		// Agent chats need native surfaces.
		let surfaces = term.screen().surface_env();
		term
			.screen_mut()
			.set_surface_env(crate::SurfaceEnv { enabled: true, ..surfaces });
		term
			.screen_mut()
			.set_command_options(crate::command::ResolveOptions {
				acp_exe: Some(fake_tern.to_string_lossy().into_owned()),
				..crate::command::ResolveOptions::default()
			});
		let (started, r4) = submit(&mut term, "claude hi there");
		assert_eq!(started, ["claude hi there"], "{shell_id}");
		assert_eq!(r4.status, 0, "{shell_id}");
		let want_args = "acp\n--typed=claude\nhi\nthere\n";
		assert_eq!(fs::read_to_string(&acp_args).unwrap_or_default(), want_args, "{shell_id}");
		let txt = screen_text(&term);
		assert!(txt.contains("ACP_RAN"), "{shell_id}: {txt}");
		assert!(txt.contains("❯  claude hi there"), "{shell_id}: {txt}");
		assert!(!txt.contains("--typed"), "{shell_id}: displayed the rewrite:\n{txt}");
		// prompt_toolkit fills a new prompt's history in a task of its own:
		// an Up before that does nothing, so Up again while the line stays
		// empty.
		let input = |term: &Terminal| {
			term.screen().input_start().map(|(row, col)| {
				row_text(term, row)
					.chars()
					.skip(usize::from(col))
					.collect::<String>()
			})
		};
		let mut recalled = false;
		for _ in 0..10 {
			term.write(b"\x1b[A");
			recalled = pump_until(&mut term, Duration::from_millis(400), |term, _| {
				input(term).is_some_and(|line| line.contains("claude hi there"))
			});
			if recalled
				|| input(&term)
					.is_some_and(|line| !line.trim().trim_end_matches("─╯").trim().is_empty())
			{
				break;
			}
		}
		assert!(recalled, "{shell_id}: Up recalled nothing:\n{}", screen_text(&term));
		let (started, _) = submit(&mut term, "");
		assert_eq!(started, ["claude hi there"], "{shell_id}: history lost the typed line");
		assert_eq!(fs::read_to_string(&acp_args).unwrap(), want_args.repeat(2), "{shell_id}");
		term
			.screen_mut()
			.set_command_options(crate::command::ResolveOptions::default());

		// A question goes to Tern's Ask: nothing runs and the editor keeps
		// reading keys, with an empty line.
		let question = "? why is the sky blue";
		term.write(question.as_bytes());
		term.write(b"\r");
		let mut asked = false;
		let mut ran = Vec::new();
		assert!(
			pump_until(&mut term, Duration::from_secs(10), |term, events| {
				for event in events.drain(..) {
					match event {
						Event::BridgeAccept(line) => asked |= line == question,
						Event::CommandStarted { cmdline } => ran.push(cmdline),
						_ => {},
					}
				}
				asked && term.screen().bridge_ready()
			}),
			"{shell_id}: question not accepted:\n{}",
			screen_text(&term)
		);
		pump_until(&mut term, Duration::from_millis(300), |_, events| {
			for event in events.drain(..) {
				if let Event::CommandStarted { cmdline } = event {
					ran.push(cmdline);
				}
			}
			false
		});
		assert!(ran.is_empty(), "{shell_id}: a question ran {ran:?}");
		assert!(term.screen().bridge_ready() && !term.password_input(), "{shell_id}");
		let (started, _) = submit(&mut term, "echo AFTER_ASK");
		assert_eq!(started, ["echo AFTER_ASK"], "{shell_id}: the question stayed in the editor");

		// Blank Enter starts no command and keeps the status and its rows:
		// the header's row turns into a blank separator and the input row
		// into a chevron, with the next frame under them. (From a cleared
		// screen, so that nothing scrolls.)
		let (_, r5) = submit(&mut term, "sh -c 'exit 3'");
		assert_eq!(r5.status, 3, "{shell_id}");
		term.clear();
		assert!(
			pump_until(&mut term, Duration::from_secs(5), |term, _| {
				term.screen().bridge_ready() && term.screen().input_start() == Some((1, 3))
			}),
			"{shell_id}: clear lost the prompt:\n{}",
			screen_text(&term)
		);
		let (started, r6) = submit(&mut term, "");
		assert!(started.is_empty(), "{shell_id}: blank Enter ran {started:?}");
		assert_eq!(r6.status, 3, "{shell_id}: blank Enter lost the status");
		assert!(
			pump_until(&mut term, Duration::from_secs(5), |term, _| {
				term.screen().input_start() == Some((3, 3))
			}),
			"{shell_id}: blank Enter must keep its two rows:\n{}",
			screen_text(&term)
		);
		assert_eq!(row_text(&term, 0).trim(), "", "{shell_id}");
		assert_eq!(row_text(&term, 1).trim(), "❯", "{shell_id}");
		assert!(header_above_input(&term, &dir), "{shell_id}");
		assert!(!term.password_input(), "{shell_id}");

		// Typeahead: two lines in one write, both before the first answer,
		// run in order.
		term.write(b"echo TA_ONE\recho TA_TWO\r");
		let (started, _) = prompts(&mut term, 2);
		assert_eq!(started, ["echo TA_ONE", "echo TA_TWO"], "{shell_id}");
		let txt = screen_text(&term);
		let one = txt.lines().position(|l| l.trim() == "TA_ONE");
		let two = txt.lines().position(|l| l.trim() == "TA_TWO");
		assert!(one.is_some() && one < two, "{shell_id}: typeahead out of order:\n{txt}");

		// A command's hidden read, unlike the idle prompt, needs protection.
		term.write(b"sh -c 'stty -echo; read x; stty echo'\r");
		let hidden = pump_until(&mut term, Duration::from_secs(10), |term, _| term.password_input());
		assert!(hidden, "{shell_id}: missed the command's hidden read");
		term.write(b"secret\r");
		assert_eq!(next_prompt(&mut term).1.status, 0, "{shell_id}");
		assert!(!term.password_input(), "{shell_id}: lock after the command ended");

		// A line longer than any canonical tty line runs intact.
		let payload = format!("prefix{}終suffix", "x".repeat(4608));
		let line = format!("sh -c 'printf %s \"$0\" >received; exit 42' {payload}");
		let (started, r7) = submit(&mut term, &line);
		assert_eq!(started, [line.as_str()], "{shell_id}: lost the long line");
		assert_eq!(r7.status, 42, "{shell_id}: lost end of long command");
		assert_eq!(fs::read_to_string(home.join("received")).unwrap_or_default(), payload);

		// Leaving: the shell's own prompt and marks take over.
		let leave = term.screen().bridge_leave_frame();
		term.write(&leave);
		let raw_ok = pump_until(&mut term, Duration::from_secs(10), |term, _events| {
			!term.screen().bridge_active()
				&& (0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
		});
		assert!(raw_ok, "{shell_id}: failed to leave to raw mode:\n{}", screen_text(&term));
		term.write(b"echo IN_RAW_NOW\r");
		let mut raw_started = false;
		let ran_raw = pump_until(&mut term, Duration::from_secs(10), |term, events| {
			raw_started |= events
				.drain(..)
				.any(|e| matches!(e, Event::CommandStarted { .. }));
			raw_started && screen_text(term).lines().any(|l| l.trim() == "IN_RAW_NOW")
		});
		assert!(ran_raw, "{shell_id}: raw mode command failed:\n{}", screen_text(&term));
		assert!(!term.screen().bridge_active(), "{shell_id}");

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
	fn zsh_menu_inserts_the_pick_in_the_shells_own_line() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		let home = scratch("zsh-menu");
		fs::create_dir_all(&home).unwrap();
		fs::write(home.join(".zshrc"), "PS1='test> '\nautoload -Uz compinit && compinit -D\n")
			.unwrap();
		fs::write(home.join("alpha-one"), "first file\n").unwrap();
		fs::write(home.join("alpha-two"), "second file\n").unwrap();
		let mut term = spawn_shell_pty(
			"/bin/zsh",
			&["-i"],
			&home,
			ShellIntegration::Flags("no-bridge".to_owned()),
			&[("TERN_COMPLETE".to_owned(), "1".to_owned())],
		);
		let timeout = Duration::from_secs(10);
		assert!(pump_until(&mut term, timeout, |term, _| term.screen().shell_prompt_ready()));
		term.write(b"cat alpha-\t");
		assert!(pump_until(&mut term, timeout, |term, events| {
			for event in events.drain(..) {
				if let Event::Completion(request) = event {
					term.write(&crate::completion::ack(request.id));
					assert!(request.items.iter().any(|i| i.word == "alpha-two"));
					term.write(&crate::completion::pick(request.id, "alpha-two", &request.prefix));
					return true;
				}
			}
			false
		}));
		assert!(pump_until(&mut term, timeout, |term, _| {
			screen_text(term).contains("cat alpha-two")
		}));
		term.write(b"\r");
		assert!(pump_until(&mut term, timeout, |term, _| {
			screen_text(term).contains("second file")
		}));
		let _ = fs::remove_dir_all(&home);
	}

	/// Theme hooks stay quiet under the native prompt while the user's own
	/// hooks see each status; leaving brings the theme back.
	#[cfg(unix)]
	fn test_theme_hooks(shell: &str) {
		let Some(program) = which(shell) else {
			return;
		};
		let home = scratch(&format!("{shell}-hooks"));
		fs::create_dir_all(&home).unwrap();
		let common = r#"
			starship_precmd() { echo starship >> theme; }
			_omp_precmd() { echo posh >> theme; }
			user_hook() { echo "$?" >> statuses; }
		"#;
		let (rc, body) = if shell == "zsh" {
			(
				".zshrc",
				r"
				typeset -gi __p9k_enabled=1
				_p9k_precmd() { echo p10k >> theme; }
				prompt_powerlevel9k_teardown() { __p9k_enabled=0; precmd_functions=(${precmd_functions:#_p9k_precmd}); }
				precmd_functions+=(_p9k_precmd starship_precmd _omp_precmd user_hook)
			",
			)
		} else {
			(".bashrc", "PROMPT_COMMAND='starship_precmd; _omp_precmd; user_hook'\n")
		};
		fs::write(home.join(rc), format!("{common}\n{body}")).unwrap();
		let mut term = spawn_shell_pty(&program, &["-i"], &home, ShellIntegration::Enabled, &[]);
		next_prompt(&mut term);
		let cmd = if shell == "zsh" {
			"if (( __p9k_enabled )); then (exit 73); else false; fi"
		} else {
			"false"
		};
		let (started, ready) = submit(&mut term, cmd);
		assert_eq!(started, [cmd], "{shell}");
		assert_eq!(ready.status, 1, "{shell}");
		assert!(
			!home.join("theme").exists(),
			"{shell}: a theme ran under the native prompt: {:?}",
			fs::read_to_string(home.join("theme"))
		);
		assert!(
			fs::read_to_string(home.join("statuses"))
				.unwrap_or_default()
				.lines()
				.any(|s| s == "1"),
			"{shell}: user hook missed the exit status"
		);
		let leave = term.screen().bridge_leave_frame();
		term.write(&leave);
		assert!(
			pump_until(&mut term, Duration::from_secs(10), |term, _| {
				!term.screen().bridge_active() && home.join("theme").exists()
			}),
			"{shell}: leaving did not bring the theme back:\n{}",
			screen_text(&term)
		);
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn zsh_native_prompt_excludes_theme_hooks_but_keeps_user_hooks() {
		test_theme_hooks("zsh");
	}

	#[cfg(unix)]
	#[test]
	fn bash_native_prompt_excludes_theme_hooks_but_keeps_user_hooks() {
		test_theme_hooks("bash");
	}

	const POSIX_RC: &str = "alias myalias='echo FROM_ALIAS'\nmywrap() { echo FROM_WRAP \"$@\"; }\n";

	#[cfg(unix)]
	#[test]
	fn zsh_line_and_raw_fallback() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		test_line_lifecycle("zsh-line", "/bin/zsh", &["-i"], "zsh", ".zshrc", POSIX_RC);
		test_raw_fallback("zsh-raw", "/bin/zsh", &["-i"], ".zshrc", "PS1='$ '\n");
	}

	/// Waits for the next command to start and the prompt after it: the
	/// lines the editor asked about meanwhile and the commands started.
	#[cfg(unix)]
	fn run_counting_accepts(term: &mut Terminal, keys: &str) -> (Vec<String>, Vec<String>) {
		let (mut accepts, mut started, mut ready) = (Vec::new(), Vec::new(), false);
		term.write(keys.as_bytes());
		let ok = pump_until(term, Duration::from_secs(15), |term, events| {
			for event in events.drain(..) {
				match event {
					Event::BridgeAccept(line) => accepts.push(line),
					Event::CommandStarted { cmdline } => started.push(cmdline),
					Event::BridgeReady(_) => ready = !started.is_empty(),
					_ => {},
				}
			}
			ready && term.screen().bridge_ready()
		});
		assert!(ok, "{keys:?}: no prompt after {started:?}:\n{}", screen_text(term));
		(accepts, started)
	}

	/// Only a whole answer frame for the line zsh sent is used.
	#[cfg(unix)]
	#[test]
	fn zsh_ignores_forged_answers() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		test_forged_answers("zsh-forged", "/bin/zsh", &["-i"], ".zshrc");
	}

	/// A line zsh continues (open quote, here-document, block, trailing `\`
	/// or `&&`) goes to its continuation prompt without asking Tern; the
	/// whole command is asked about once and runs once, rewritten too. A
	/// question's apostrophe opens no quote.
	#[cfg(unix)]
	#[test]
	fn zsh_asks_once_per_complete_command() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		let (home, mut term) =
			spawn_rewriting("zsh-continued", "/bin/zsh", &["-i"], ".zshrc", "PS2='> '\n");
		for (keys, line, out) in [
			("echo \"one\rtwo\"\r", "echo \"one\ntwo\"", "two"),
			("cat <<EOF\rhere doc\rEOF\r", "cat <<EOF\nhere doc\nEOF", "here doc"),
			("if true; then\recho in block\rfi\r", "if true; then\necho in block\nfi", "in block"),
			("echo back\\\rslash\r", "echo back\\\nslash", "backslash"),
			("echo and &&\recho more\r", "echo and &&\necho more", "more"),
			("echo single\r", "echo single", "single"),
		] {
			let (accepts, started) = run_counting_accepts(&mut term, keys);
			assert_eq!(accepts, [line], "{keys:?}: requests");
			assert_eq!(started, [line], "{keys:?}: commands");
			let txt = screen_text(&term);
			assert!(txt.lines().any(|l| l.trim() == out), "{keys:?}: missing {out:?}:\n{txt}");
		}
		// A continued command Tern answers with another runs that one, once,
		// recorded as typed. (Tern runs multi-line commands as typed; this
		// answer comes first in the editor's input, as one may.)
		let line = "echo \"multi\nline\"";
		let mut keys = "echo \"multi\rline\"\r".to_owned();
		keys.push_str(&String::from_utf8(bridge::encode_run(line, "echo REWRITTEN", false)).unwrap());
		let (accepts, started) = run_counting_accepts(&mut term, &keys);
		assert_eq!(accepts, [line], "continued rewrite: requests");
		assert_eq!(started, [line], "continued rewrite: commands");
		let txt = screen_text(&term);
		assert!(txt.lines().any(|l| l.trim() == "REWRITTEN"), "{txt}");
		assert!(!txt.lines().any(|l| l.trim() == "multi"), "ran the typed line:\n{txt}");

		let question = "? what's this";
		term.write(format!("{question}\r").as_bytes());
		let (mut asked, mut ran) = (Vec::new(), Vec::new());
		pump_until(&mut term, Duration::from_secs(3), |_, events| {
			for event in events.drain(..) {
				match event {
					Event::BridgeAccept(line) => asked.push(line),
					Event::CommandStarted { cmdline } => ran.push(cmdline),
					_ => {},
				}
			}
			false
		});
		assert_eq!(asked, [question]);
		assert!(ran.is_empty(), "a question ran {ran:?}");
		let (accepts, started) = run_counting_accepts(&mut term, "echo after\r");
		assert_eq!(
			(accepts, started),
			(vec!["echo after".to_owned()], vec!["echo after".to_owned()])
		);
		let _ = fs::remove_dir_all(&home);
	}

	/// A line whose request Tern could not read in one piece runs as typed,
	/// at once, without a request.
	#[cfg(unix)]
	#[test]
	fn zsh_runs_an_oversize_line_without_asking() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		let (home, mut term) = spawn_rewriting("zsh-oversize", "/bin/zsh", &["-i"], ".zshrc", "");
		let payload = "x".repeat(crate::parser::MAX_ESCAPE_CODE_LENGTH);
		let line = format!("printf %s {payload} | wc -c >received");
		term.write(b"\x1b[200~");
		term.write(line.as_bytes());
		term.write(b"\x1b[201~");
		assert!(pump_until(&mut term, Duration::from_secs(20), |term, _| {
			term.screen().bridge_ready() && screen_text(term).contains("xxxxx")
		}));
		let at = Instant::now();
		let (accepts, started) = run_counting_accepts(&mut term, "\r");
		assert!(accepts.is_empty(), "asked about an oversize line");
		assert_eq!(started.len(), 1);
		assert!(at.elapsed() < Duration::from_secs(4), "waited for an answer: {:?}", at.elapsed());
		let count = fs::read_to_string(home.join("received")).unwrap_or_default();
		assert_eq!(count.trim(), payload.len().to_string());
		assert!(!screen_text(&term).contains("\"line\""), "{}", screen_text(&term));
		let _ = fs::remove_dir_all(&home);
	}

	/// zsh prints both rows of its prompt: the header's row, which Tern
	/// marks, and the input row, framed at its first cells. Each redraw (a
	/// prompt reset, Ctrl+L, a resize) keeps one header right above the
	/// input row, and output that did not end its line stays above it.
	#[cfg(unix)]
	#[test]
	fn zsh_prints_the_header_row_on_every_redraw() {
		if !Path::new("/bin/zsh").exists() {
			return;
		}
		let home = scratch("zsh-rows");
		fs::create_dir_all(&home).unwrap();
		fs::write(
			home.join(".zshrc"),
			"_redraw() { zle reset-prompt; }\nzle -N _redraw\nbindkey '^G' _redraw\n",
		)
		.unwrap();
		let dir = home.file_name().unwrap().to_string_lossy().into_owned();
		let mut term = spawn_shell_pty("/bin/zsh", &["-i"], &home, ShellIntegration::Enabled, &[]);
		next_prompt(&mut term);
		let one_frame = |term: &Terminal| {
			header_above_input(term, &dir)
				&& (0..term.screen().rows())
					.filter(|&row| row_text(term, row).contains(&dir))
					.count()
					== 1
		};
		let settle = |term: &mut Terminal, what: &str, f: &dyn Fn(&Terminal) -> bool| {
			assert!(
				pump_until(term, Duration::from_secs(5), |term, _| {
					term.screen().bridge_ready() && f(term)
				}),
				"{what}:\n{}",
				screen_text(term)
			);
		};
		settle(&mut term, "first prompt", &one_frame);
		let (input, _) = term.screen().input_start().unwrap();
		assert!(row_text(&term, input).starts_with("╰─ "), "{}", row_text(&term, input));

		term.write(b"echo typed\x07");
		settle(&mut term, "reset-prompt", &|term| {
			one_frame(term)
				&& term.screen().input_start() == Some((input, 3))
				&& row_text(term, input).contains("╰─ echo typed")
		});

		term.write(b"\x0c");
		settle(&mut term, "Ctrl+L", &|term| {
			one_frame(term)
				&& term.screen().input_start() == Some((1, 3))
				&& row_text(term, 1).contains("echo typed")
		});

		term.resize(70, 30);
		settle(&mut term, "resize", &|term| {
			one_frame(term)
				&& row_text(term, term.screen().input_start().unwrap().0).contains("echo typed")
		});

		term.write(b"\x15printf no-newline\r");
		next_prompt(&mut term);
		settle(&mut term, "partial output", &|term| {
			one_frame(term)
				&& screen_text(term)
					.lines()
					.any(|l| l.starts_with("no-newline"))
		});
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn bash_line_and_raw_fallback() {
		let Some(bash) = which("bash") else {
			return;
		};
		test_line_lifecycle("bash-line", &bash, &[], "bash", ".bashrc", POSIX_RC);
		test_raw_fallback("bash-raw", &bash, &[], ".bashrc", "PS1='$ '\n");
	}

	/// Starts `program` with the native prompt, Tern rewriting `claude …`
	/// lines to a fake agent's command (`command …/fake-tern acp …`).
	#[cfg(unix)]
	fn spawn_rewriting(
		tag: &str,
		program: &str,
		args: &[&str],
		rc_rel: &str,
		rc_body: &str,
	) -> (PathBuf, Terminal) {
		let home = scratch(tag);
		let rc_path = home.join(rc_rel);
		fs::create_dir_all(rc_path.parent().unwrap()).unwrap();
		fs::write(&rc_path, rc_body).unwrap();
		let fake_tern = home.join("fake-tern");
		fs::write(&fake_tern, "#!/bin/sh\necho AGENT_RAN\n").unwrap();
		{
			use std::os::unix::fs::PermissionsExt;
			fs::set_permissions(&fake_tern, fs::Permissions::from_mode(0o755)).unwrap();
		}
		let mut term = spawn_shell_pty(program, args, &home, ShellIntegration::Enabled, &[]);
		next_prompt(&mut term);
		let surfaces = term.screen().surface_env();
		term
			.screen_mut()
			.set_surface_env(crate::SurfaceEnv { enabled: true, ..surfaces });
		term
			.screen_mut()
			.set_command_options(crate::command::ResolveOptions {
				acp_exe: Some(fake_tern.to_string_lossy().into_owned()),
				..crate::command::ResolveOptions::default()
			});
		(home, term)
	}

	/// Bash history, in memory and in its file, holds the typed lines under
	/// the user's HISTCONTROL, never the commands Tern ran them as.
	#[cfg(unix)]
	fn test_bash_history(histcontrol: &str, lines: &[&str], want: &[&str]) {
		let Some(bash) = which("bash") else {
			return;
		};
		let rc = format!(
			"HISTFILE=\"$HOME/hist\"\nHISTCONTROL={histcontrol}\nPROMPT_COMMAND='history -a'\n"
		);
		let (home, mut term) =
			spawn_rewriting(&format!("bash-hist-{histcontrol}"), &bash, &[], ".bashrc", &rc);
		for line in lines {
			submit(&mut term, line);
		}
		submit(&mut term, "fc -ln 1 >\"$HOME/mem\"");
		let entries = |name: &str| -> Vec<String> {
			fs::read_to_string(home.join(name))
				.unwrap_or_default()
				.lines()
				.map(|l| {
					l.trim_start_matches('\t')
						.trim_start_matches(' ')
						.to_owned()
				})
				.filter(|l| !l.starts_with("fc -ln"))
				.collect()
		};
		assert_eq!(entries("mem"), want, "{histcontrol}: history in memory");
		assert_eq!(entries("hist"), want, "{histcontrol}: history file");
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn bash_history_keeps_typed_lines_not_rewrites() {
		test_bash_history(
			"ignoreboth",
			&["echo one", "claude hi", " claude hidden", "claude hi", "echo two"],
			&["echo one", "claude hi", "echo two"],
		);
		test_bash_history("ignorespace:erasedups", &["claude hi", "echo one", " claude hidden"], &[
			"claude hi",
			"echo one",
		]);
	}

	/// Types `line` and Enter, and waits for the next prompt: the commands
	/// started and the exit statuses finished meanwhile, and the report.
	fn submit_marks(term: &mut Terminal, line: &str) -> (Vec<String>, Vec<i32>, i32) {
		term.write(line.as_bytes());
		term.write(b"\r");
		let (mut started, mut finished, mut status) = (Vec::new(), Vec::new(), None);
		let ok = pump_until(term, Duration::from_secs(15), |term, events| {
			for event in events.drain(..) {
				match event {
					Event::CommandStarted { cmdline } => started.push(cmdline),
					Event::CommandFinished { exit_status } => finished.push(exit_status),
					Event::BridgeReady(report) => status = Some(report.status),
					_ => {},
				}
			}
			status.is_some() && term.screen().bridge_ready()
		});
		assert!(ok, "{line}: no prompt:\n{}", screen_text(term));
		(started, finished, status.unwrap())
	}

	/// Every line bash accepts starts and ends once: one bash rejects before
	/// running anything, and one starting with a subshell, which the DEBUG
	/// trap never sees.
	#[cfg(unix)]
	#[test]
	fn bash_marks_every_accepted_line() {
		let Some(bash) = which("bash") else {
			return;
		};
		let (home, mut term) = spawn_rewriting("bash-marks", &bash, &[], ".bashrc", "");
		assert_eq!(submit_marks(&mut term, "true"), (vec!["true".to_owned()], vec![0], 0));
		let line = "echo )";
		assert_eq!(submit_marks(&mut term, line), (vec![line.to_owned()], vec![2], 2));
		let line = "(echo IN_SUB; exit 3)";
		assert_eq!(submit_marks(&mut term, line), (vec![line.to_owned()], vec![3], 3));
		assert!(screen_text(&term).lines().any(|l| l.trim() == "IN_SUB"));
		assert_eq!(submit_marks(&mut term, "true"), (vec!["true".to_owned()], vec![0], 0));
		let _ = fs::remove_dir_all(&home);
	}

	/// Only a whole answer frame for the line the shell sent is used: one
	/// for another line (forged by program output) or cut short is not.
	#[cfg(unix)]
	fn test_forged_answers(tag: &str, program: &str, args: &[&str], rc_rel: &str) {
		let (home, mut term) = spawn_rewriting(tag, program, args, rc_rel, "");
		for forged in [
			&b"\x1eR\t\techo OTHER\techo PWNED_A\n"[..],
			b"\x1eL\techo PWNED_B\n",
			b"\x1eR\t\techo SAFE\techo PWNED_C",
		] {
			term.write(b"echo SAFE\r");
			term.write(forged);
			let (started, _) = next_prompt(&mut term);
			assert_eq!(started, ["echo SAFE"], "{tag}:\n{}", screen_text(&term));
			let txt = screen_text(&term);
			assert!(!txt.contains("PWNED"), "{tag}: ran a forged answer:\n{txt}");
		}
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn bash_ignores_forged_answers() {
		let Some(bash) = which("bash") else {
			return;
		};
		test_forged_answers("bash-forged", &bash, &[], ".bashrc");
	}

	#[cfg(unix)]
	#[test]
	fn fish_ignores_forged_answers() {
		let Some(fish) = which("fish") else {
			return;
		};
		test_forged_answers("fish-forged", &fish, &["-i"], ".config/fish/config.fish");
	}

	/// fish continues a line ending in a backslash and asks Tern once, for
	/// the whole of it; a `read` at a command takes its line untouched and
	/// never as a request.
	#[cfg(unix)]
	#[test]
	fn fish_continues_lines_and_leaves_reads_alone() {
		let Some(fish) = which("fish") else {
			return;
		};
		let (home, mut term) =
			spawn_rewriting("fish-cont", &fish, &["-i"], ".config/fish/config.fish", "");
		term.write(b"echo bs \\\r");
		term.write(b"tail\r");
		let (started, _) = next_prompt(&mut term);
		assert_eq!(started, ["echo bs \\\ntail"], "{}", screen_text(&term));
		assert!(screen_text(&term).lines().any(|l| l.trim() == "bs tail"));

		term.write(b"read -s -P 'pw: ' p; echo got-(string length $p)\r");
		assert!(
			pump_until(&mut term, Duration::from_secs(10), |term, _| {
				screen_text(term).lines().any(|l| l.trim() == "pw:")
			}),
			"no read:\n{}",
			screen_text(&term)
		);
		term.write(b"secret\r");
		let mut asked = Vec::new();
		assert!(
			pump_until(&mut term, Duration::from_secs(10), |term, events| {
				for event in events.drain(..) {
					if let Event::BridgeAccept(line) = event {
						asked.push(line);
					}
				}
				screen_text(term).contains("got-6") && term.screen().bridge_ready()
			}),
			"the read hung:\n{}",
			screen_text(&term)
		);
		assert!(asked.is_empty(), "sent to Tern: {asked:?}");
		let _ = fs::remove_dir_all(&home);
	}

	/// Enter on a popover with no match closes it and runs the line.
	#[cfg(unix)]
	#[test]
	fn fish_popover_enter_runs_the_line() {
		let Some(fish) = which("fish") else {
			return;
		};
		let home = scratch("fish-popover");
		fs::create_dir_all(home.join(".config/fish")).unwrap();
		fs::write(home.join("alpha_one"), "").unwrap();
		fs::write(home.join("alpha_two"), "").unwrap();
		let mut term = spawn_shell_pty(&fish, &["-i"], &home, ShellIntegration::Enabled, &[(
			"TERN_COMPLETE".to_owned(),
			"1".to_owned(),
		)]);
		next_prompt(&mut term);
		term.write(b"echo alpha_\t");
		assert!(
			pump_until(&mut term, Duration::from_secs(10), |term, events| {
				for event in events.drain(..) {
					if let Event::Completion(request) = event {
						let mut answer = crate::completion::ack(request.id);
						answer.extend(crate::completion::dismiss(request.id, &request.prefix));
						answer.push(b'\r');
						term.write(&answer);
						return true;
					}
				}
				false
			}),
			"no completion request:\n{}",
			screen_text(&term)
		);
		let (started, _) = next_prompt(&mut term);
		assert_eq!(started, ["echo alpha_"], "{}", screen_text(&term));
		let _ = fs::remove_dir_all(&home);
	}

	/// fish's session history keeps the typed lines, not the rewrites.
	#[cfg(unix)]
	#[test]
	fn fish_history_keeps_typed_lines_not_rewrites() {
		let Some(fish) = which("fish") else {
			return;
		};
		let (home, mut term) =
			spawn_rewriting("fish-hist", &fish, &["-i"], ".config/fish/config.fish", "set -g x 1\n");
		for line in ["echo one", "claude hi", " claude hidden", "echo two"] {
			submit(&mut term, line);
		}
		submit(&mut term, "history --reverse >$HOME/mem");
		let mem = fs::read_to_string(home.join("mem")).unwrap_or_default();
		let mem: Vec<&str> = mem.lines().filter(|l| !l.starts_with("history")).collect();
		assert_eq!(mem, ["echo one", "claude hi", "echo two"]);
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn fish_line_and_raw_fallback() {
		let Some(fish) = which("fish") else {
			return;
		};
		let rc = "alias myalias 'echo FROM_ALIAS'\nfunction mywrap; echo FROM_WRAP $argv; end\n";
		test_line_lifecycle("fish-line", &fish, &["-i"], "fish", ".config/fish/config.fish", rc);
		test_raw_fallback("fish-raw", &fish, &["-i"], ".config/fish/config.fish", "");
	}

	#[cfg(unix)]
	#[test]
	fn pwsh_line() {
		let Some(pwsh) = which("pwsh") else {
			return;
		};
		let rc = "function FROM_ALIAS { 'FROM_ALIAS' }\nSet-Alias myalias FROM_ALIAS\n";
		test_line_lifecycle(
			"pwsh-line",
			&pwsh,
			&["-NoLogo"],
			"pwsh",
			".config/powershell/Microsoft.PowerShell_profile.ps1",
			rc,
		);
	}

	/// Whether `nu` is one the integration script runs in (0.111 or later).
	#[cfg(unix)]
	fn nu_current(nu: &str) -> bool {
		let out = std::process::Command::new(nu)
			.arg("--version")
			.output()
			.expect("nu --version");
		let version = String::from_utf8_lossy(&out.stdout);
		let mut parts = version
			.trim()
			.split('.')
			.map(|p| p.parse::<u32>().unwrap_or(0));
		let (major, minor) = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
		major > 0 || minor >= 111
	}

	#[cfg(unix)]
	#[test]
	fn nu_line() {
		let Some(nu) = which("nu") else {
			return;
		};
		let rc = "$env.config.show_banner = false\nalias myalias = echo FROM_ALIAS\n";
		if !nu_current(&nu) {
			// An older nu keeps its own prompt, with its own marks.
			let home = scratch("nu-old");
			fs::create_dir_all(&home).unwrap();
			fs::write(home.join("config.nu"), rc).unwrap();
			let config = home.join("config.nu").to_string_lossy().into_owned();
			let mut term = spawn_shell_pty(
				&nu,
				&["--config", &config, "-i"],
				&home,
				ShellIntegration::Enabled,
				&[],
			);
			let prompted = pump_until(&mut term, Duration::from_secs(15), |term, _| {
				(0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
			});
			assert!(prompted, "old nu: no prompt:\n{}", screen_text(&term));
			term.write(b"^sh -c 'echo OLD_NU_OK; exit 4'\r");
			let mut exit_code = None;
			let ran = pump_until(&mut term, Duration::from_secs(10), |term, events| {
				for event in events.drain(..) {
					if let Event::CommandFinished { exit_status } = event {
						exit_code = Some(exit_status);
					}
				}
				exit_code.is_some() && screen_text(term).contains("OLD_NU_OK")
			});
			assert!(ran, "old nu: the command did not run:\n{}", screen_text(&term));
			assert_eq!(exit_code, Some(4));
			assert!(!term.screen().bridge_active() && !screen_text(&term).contains("Error"));
			let _ = fs::remove_dir_all(&home);
			return;
		}
		#[expect(
			clippy::literal_string_with_formatting_args,
			reason = "`{home}` is test_line_lifecycle's placeholder, not a format argument"
		)]
		test_line_lifecycle(
			"nu-line",
			&nu,
			&["--config", "{home}/config.nu", "-i"],
			"nu",
			"config.nu",
			rc,
		);
	}

	#[cfg(unix)]
	#[test]
	fn pwsh_ignores_forged_answers() {
		let Some(pwsh) = which("pwsh") else {
			return;
		};
		test_forged_answers(
			"pwsh-forged",
			&pwsh,
			&["-NoLogo"],
			".config/powershell/Microsoft.PowerShell_profile.ps1",
		);
	}

	#[cfg(unix)]
	#[test]
	fn nu_ignores_forged_answers() {
		let Some(nu) = which("nu").filter(|nu| nu_current(nu)) else {
			return;
		};
		test_forged_answers("nu-forged", &nu, &["-n", "-i"], "unused");
	}

	#[cfg(unix)]
	#[test]
	fn xonsh_ignores_forged_answers() {
		let Some(xonsh) = which("xonsh") else {
			return;
		};
		test_forged_answers("xonsh-forged", &xonsh, &[], ".xonshrc");
	}

	/// PowerShell: after `Set-PSReadLineOption -EditMode`, which builds new
	/// key tables, Enter still asks Tern (a `?` question goes to it, nothing
	/// runs) and leaving the native prompt types nothing into the line.
	fn check_edit_mode_rebinds(tag: &str, term: &mut Terminal, mode: &str) {
		let (started, _) = submit(term, &format!("Set-PSReadLineOption -EditMode {mode}"));
		assert_eq!(started.len(), 1, "{tag}: {started:?}");
		term.write(b"? where am i\r");
		let mut asked = false;
		let mut ran = Vec::new();
		let ok = pump_until(term, Duration::from_secs(10), |term, events| {
			for event in events.drain(..) {
				match event {
					Event::BridgeAccept(line) => asked |= line == "? where am i",
					Event::CommandStarted { cmdline } => ran.push(cmdline),
					_ => {},
				}
			}
			asked && term.screen().bridge_ready()
		});
		assert!(
			ok && ran.is_empty(),
			"{tag}: Enter lost Tern after {mode} ({ran:?}):\n{}",
			screen_text(term)
		);
		let leave = term.screen().bridge_leave_frame();
		term.write(&leave);
		let left = pump_until(term, Duration::from_secs(10), |term, _| {
			!term.screen().bridge_active()
				&& (0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
		});
		assert!(left, "{tag}: did not leave after {mode}:\n{}", screen_text(term));
		pump_until(term, Duration::from_millis(500), |_, _| false);
		// Vi starts a line in insert mode.
		term.write(b"echo AFTER_LEAVE\r");
		let ran = pump_until(term, Duration::from_secs(10), |term, _| {
			screen_text(term).lines().any(|l| l.trim() == "AFTER_LEAVE")
		});
		let txt = screen_text(term);
		assert!(ran, "{tag}: the shell's own prompt lost the line:\n{txt}");
		assert!(
			!txt.contains("Eecho") && !txt.contains("^^"),
			"{tag}: the leave frame was typed:\n{txt}"
		);
	}

	#[cfg(unix)]
	#[test]
	fn pwsh_edit_mode_change_keeps_tern_keys() {
		let Some(pwsh) = which("pwsh") else {
			return;
		};
		let home = scratch("pwsh-editmode");
		fs::create_dir_all(&home).unwrap();
		let mut term = spawn_shell_pty(&pwsh, &["-NoLogo"], &home, ShellIntegration::Enabled, &[]);
		next_prompt(&mut term);
		check_edit_mode_rebinds("pwsh", &mut term, "Vi");
		let _ = fs::remove_dir_all(&home);
	}

	/// Lines typed while xonsh starts run in order, and Tern's answers to
	/// them never show: `prompt_toolkit` takes them before it puts the
	/// terminal in raw mode, where the kernel would echo the answer frames.
	#[cfg(unix)]
	#[test]
	fn xonsh_typeahead_shows_no_answer_frames() {
		let Some(xonsh) = which("xonsh") else {
			return;
		};
		let home = scratch("xonsh-early-lines");
		fs::create_dir_all(&home).unwrap();
		fs::write(home.join(".xonshrc"), "import time\ntime.sleep(1)\n").unwrap();
		let mut term = spawn_shell_pty(&xonsh, &[], &home, ShellIntegration::Enabled, &[]);
		let starting = pump_until(&mut term, Duration::from_secs(15), |term, _| {
			term.screen().bridge_starting().is_some()
		});
		assert!(starting, "no startup announced:\n{}", screen_text(&term));
		term.write(b"echo EARLY_ONE\recho EARLY_TWO\r");
		let (started, _) = prompts(&mut term, 3);
		assert_eq!(started, ["echo EARLY_ONE", "echo EARLY_TWO"], "{}", screen_text(&term));
		let txt = screen_text(&term);
		assert!(
			!txt.contains("^^") && !txt.contains("echo EARLY_TWO\techo"),
			"an answer frame showed:\n{txt}"
		);
		let _ = fs::remove_dir_all(&home);
	}

	/// Leaving the native prompt mid-line takes xonsh's native rows away:
	/// the half-typed line shows once, on the shell's own prompt.
	#[cfg(unix)]
	#[test]
	fn xonsh_leaving_keeps_no_input_row() {
		let Some(xonsh) = which("xonsh") else {
			return;
		};
		let home = scratch("xonsh-leave");
		fs::create_dir_all(&home).unwrap();
		fs::write(home.join(".xonshrc"), "").unwrap();
		let mut term = spawn_shell_pty(&xonsh, &[], &home, ShellIntegration::Enabled, &[]);
		next_prompt(&mut term);
		term.write(b"echo half-typed");
		assert!(pump_until(&mut term, Duration::from_secs(5), |term, _| {
			screen_text(term).contains("echo half-typed")
		}));
		let leave = term.screen().bridge_leave_frame();
		term.write(&leave);
		let left = pump_until(&mut term, Duration::from_secs(10), |term, _| {
			!term.screen().bridge_active()
				&& (0..term.screen().rows()).any(|row| term.screen().prompt_mark(row) == Prompt::Start)
				&& screen_text(term).contains("echo half-typed")
		});
		assert!(left, "did not leave:\n{}", screen_text(&term));
		pump_until(&mut term, Duration::from_millis(500), |_, _| false);
		let txt = screen_text(&term);
		assert_eq!(txt.matches("echo half-typed").count(), 1, "the old input row stayed:\n{txt}");
		let _ = fs::remove_dir_all(&home);
	}

	/// The shell announces its startup (`tbr;s`), so that Tern holds the keys
	/// typed meanwhile and shows the header, until its first prompt.
	#[cfg(unix)]
	fn test_startup_announced(tag: &str, program: &str, args: &[&str], rc_rel: &str, rc_body: &str) {
		let home = scratch(tag);
		let rc_path = home.join(rc_rel);
		fs::create_dir_all(rc_path.parent().unwrap()).unwrap();
		fs::write(&rc_path, rc_body).unwrap();
		// nu says it created a missing env.nu.
		fs::write(home.join("env.nu"), "").unwrap();
		let home_str = home.to_string_lossy().into_owned();
		let args: Vec<String> = args
			.iter()
			.map(|a| a.replace("{home}", &home_str))
			.collect();
		let args: Vec<&str> = args.iter().map(String::as_str).collect();
		let mut term = spawn_shell_pty(program, &args, &home, ShellIntegration::Enabled, &[]);
		let starting = pump_until(&mut term, Duration::from_secs(15), |term, _| {
			term.screen().bridge_starting().is_some()
		});
		assert!(starting, "{tag}: no startup announced:\n{}", screen_text(&term));
		next_prompt(&mut term);
		assert!(term.screen().bridge_starting().is_none(), "{tag}: still starting");
		let txt = screen_text(&term);
		assert!(
			header_above_input(&term, &home.file_name().unwrap().to_string_lossy()),
			"{tag}:\n{txt}"
		);
		let (started, _) = submit(&mut term, "echo AFTER_START");
		assert_eq!(started, ["echo AFTER_START"], "{tag}");
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn pwsh_nu_xonsh_announce_their_startup() {
		if let Some(pwsh) = which("pwsh") {
			test_startup_announced(
				"pwsh-early",
				&pwsh,
				&["-NoLogo"],
				".config/powershell/Microsoft.PowerShell_profile.ps1",
				"",
			);
		}
		if let Some(nu) = which("nu").filter(|nu| nu_current(nu)) {
			test_startup_announced(
				"nu-early",
				&nu,
				&["--env-config", "{home}/env.nu", "--config", "{home}/config.nu", "-i"],
				"config.nu",
				"$env.config.show_banner = false\n$env.config.hooks.pre_prompt = [{|| if ($env.SLEPT? \
				 == null) { sleep 1sec; $env.SLEPT = 1 } }]\n",
			);
		}
		if let Some(xonsh) = which("xonsh") {
			test_startup_announced(
				"xonsh-early",
				&xonsh,
				&[],
				".xonshrc",
				"import time\ntime.sleep(1)\n",
			);
		}
	}

	/// An editor's menu (completions under the input row) keeps the header
	/// and the typed line in their rows; Ctrl+C with it open compacts that
	/// frame like any other and leaves one input row, the new one.
	#[cfg(unix)]
	fn test_menu_then_interrupt(
		tag: &str,
		program: &str,
		args: &[&str],
		rc_rel: &str,
		rc_body: &str,
	) {
		let home = scratch(tag);
		let rc_path = home.join(rc_rel);
		fs::create_dir_all(rc_path.parent().unwrap()).unwrap();
		fs::write(&rc_path, rc_body).unwrap();
		for name in ["menu_alpha", "menu_beta"] {
			fs::create_dir_all(home.join(name)).unwrap();
		}
		let home_str = home.to_string_lossy().into_owned();
		let args: Vec<String> = args
			.iter()
			.map(|a| a.replace("{home}", &home_str))
			.collect();
		let args: Vec<&str> = args.iter().map(String::as_str).collect();
		let dir = home.file_name().unwrap().to_string_lossy().into_owned();
		let mut term = spawn_shell_pty(program, &args, &home, ShellIntegration::Enabled, &[]);
		next_prompt(&mut term);
		term.write(b"ls menu_");
		term.write(b"\t");
		let input_rows = |term: &Terminal| {
			screen_text(term)
				.lines()
				.filter(|l| l.starts_with('╰'))
				.count()
		};
		let shown = pump_until(&mut term, Duration::from_secs(5), |term, _| {
			let txt = screen_text(term);
			txt.contains("menu_alpha") && txt.contains("menu_beta")
		});
		assert!(shown, "{tag}: no menu:\n{}", screen_text(&term));
		let (row, _) = term.screen().input_start().expect("input row");
		assert!(
			header_above_input(&term, &dir),
			"{tag}: the menu took the header:\n{}",
			screen_text(&term)
		);
		assert!(
			row_text(&term, row).contains("ls menu_"),
			"{tag}: the menu hid the line:\n{}",
			screen_text(&term)
		);
		term.write(b"\x03");
		let ok = pump_until(&mut term, Duration::from_secs(5), |term, _| {
			term.screen().bridge_ready()
				&& term.screen().input_start().is_some_and(|(r, _)| r > row)
				&& header_above_input(term, &dir)
				&& input_rows(term) == 1
		});
		assert!(ok, "{tag}: Ctrl+C with the menu open left a frame:\n{}", screen_text(&term));
		assert!(row_text(&term, row).starts_with('❯'), "{tag}:\n{}", screen_text(&term));
		let (started, _) = submit(&mut term, "echo AFTER_MENU");
		assert_eq!(started, ["echo AFTER_MENU"], "{tag}");
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn nu_xonsh_menus_keep_their_rows() {
		if let Some(nu) = which("nu").filter(|nu| nu_current(nu)) {
			test_menu_then_interrupt(
				"nu-menu",
				&nu,
				&["--config", "{home}/config.nu", "-i"],
				"config.nu",
				"$env.config.show_banner = false\n",
			);
		}
		if let Some(xonsh) = which("xonsh") {
			test_menu_then_interrupt("xonsh-menu", &xonsh, &[], ".xonshrc", "");
		}
	}

	/// nu runs a rewritten external named otherwise than by a plain word
	/// (`^claude`, its path) as Tern answers, and Up recalls it as typed; an
	/// error in Tern's command shows none of the hooks that run it.
	#[cfg(unix)]
	#[test]
	fn nu_rewrites_keep_the_typed_line() {
		let Some(nu) = which("nu").filter(|nu| nu_current(nu)) else {
			return;
		};
		let (home, mut term) = spawn_rewriting("nu-rewrite", &nu, &["-n", "-i"], "unused", "");
		for line in ["^claude hi", "/opt/none/claude hi", "claude hi"] {
			let (started, r) = submit(&mut term, line);
			assert_eq!(started, [line], "{}", screen_text(&term));
			assert_eq!(r.status, 0, "{line}:\n{}", screen_text(&term));
			term.write(b"\x1b[A");
			let (started, _) = submit(&mut term, "");
			assert_eq!(started, [line], "Up lost the typed line:\n{}", screen_text(&term));
		}
		let ran = screen_text(&term).matches("AGENT_RAN").count();
		assert_eq!(ran, 6, "{}", screen_text(&term));
		term.write(b"clear\r");
		next_prompt(&mut term);
		term
			.screen_mut()
			.set_command_options(crate::command::ResolveOptions {
				acp_exe: Some(home.join("missing-tern").to_string_lossy().into_owned()),
				..crate::command::ResolveOptions::default()
			});
		let (_, r) = submit(&mut term, "claude hi");
		assert_ne!(r.status, 0);
		let txt = screen_text(&term);
		assert!(txt.contains("missing-tern"), "no error shown:\n{txt}");
		for internal in ["__tern_run", "def --wrapped", "overlay", "alias claude"] {
			assert!(!txt.contains(internal), "the error shows {internal:?}:\n{txt}");
		}
		let _ = fs::remove_dir_all(&home);
	}

	#[cfg(unix)]
	#[test]
	fn xonsh_line() {
		let Some(xonsh) = which("xonsh") else {
			return;
		};
		let rc = "aliases['myalias'] = 'echo FROM_ALIAS'\n";
		test_line_lifecycle("xonsh-line", &xonsh, &[], "xonsh", ".xonshrc", rc);
	}

	/// The native prompt on Windows' pseudoconsoles: pwsh 7, Windows
	/// PowerShell and nushell end to end, cmd and xonsh raw. They need the
	/// `ConPTY` Tern ships (`conpty.dll` and `OpenConsole.exe`, named by
	/// `TERN_TEST_CONPTY_DIR` here as the executable's folder holds them in a
	/// package); on Windows' own the shells keep their own prompts.
	#[cfg(windows)]
	mod windows_line_tests {
		use super::*;
		use crate::pty::conpty;

		/// The shells in a private profile: home, application data and
		/// configuration under `home`, never the user's.
		fn spawn(program: &str, args: &[&str], home: &Path, extra: &[(String, String)]) -> Terminal {
			let h = home.to_string_lossy().into_owned();
			let mut env = vec![
				("USERPROFILE".to_owned(), h.clone()),
				("HOME".to_owned(), h.clone()),
				("APPDATA".to_owned(), format!(r"{h}\AppData\Roaming")),
				("LOCALAPPDATA".to_owned(), format!(r"{h}\AppData\Local")),
				("XDG_CONFIG_HOME".to_owned(), format!(r"{h}\.config")),
				("XDG_DATA_HOME".to_owned(), format!(r"{h}\.local\share")),
				("XDG_CACHE_HOME".to_owned(), format!(r"{h}\.cache")),
				("POWERSHELL_TELEMETRY_OPTOUT".to_owned(), "1".to_owned()),
				("POWERSHELL_UPDATECHECK".to_owned(), "Off".to_owned()),
			];
			env.extend_from_slice(extra);
			Terminal::spawn_with(
				SpawnOptions {
					program,
					args,
					launcher: &[],
					cwd: home,
					cols: 120,
					rows: 30,
					config: Config::default(),
					shell_integration: ShellIntegration::Enabled,
					base_env: None,
					env: &env,
					resume: false,
				},
				stencil_thread::Wake::Noop,
			)
			.expect("spawn shell")
		}

		fn fresh_home(tag: &str) -> PathBuf {
			let home = scratch(tag);
			for dir in [r"AppData\Roaming", r"AppData\Local", r"Documents", ".config"] {
				fs::create_dir_all(home.join(dir)).unwrap();
			}
			home
		}

		/// Whether the pseudoconsole passes the native prompt's strings
		/// through; says why the test stops when it does not.
		fn verbatim(test: &str) -> bool {
			let ok = conpty::passes_strings();
			if !ok {
				eprintln!("{test}: Windows' own ConPTY; set TERN_TEST_CONPTY_DIR to the shipped one");
			}
			ok
		}

		/// Types `line` and Enter and waits for the next prompt, which must
		/// come well before the shells give up on an answer (5 s).
		fn timed_submit(term: &mut Terminal, line: &str) -> (Vec<String>, bridge::BridgeReady) {
			let start = Instant::now();
			let got = submit(term, line);
			assert!(
				start.elapsed() < Duration::from_secs(4),
				"{line:?} took {:?}: no answer?\n{}",
				start.elapsed(),
				screen_text(term)
			);
			got
		}

		/// The editor drew `text` on the input row, under its header, and
		/// nothing on the header's row.
		fn shows_typed(term: &Terminal, text: &str) -> bool {
			term.screen().input_start().is_some_and(|(row, col)| {
				col == 3
					&& row > 0
					&& row_text(term, row).contains(text)
					&& !row_text(term, row - 1).contains(text)
			})
		}

		/// Clears the screen as Tern's Clear does and waits for the prompt
		/// under a fresh header at the top.
		fn clear(tag: &str, term: &mut Terminal, dir: &str) {
			term.clear();
			assert!(
				pump_until(term, Duration::from_secs(5), |term, _| {
					term.screen().bridge_ready()
						&& term.screen().input_start() == Some((1, 3))
						&& header_above_input(term, dir)
				}),
				"{tag}: clear lost the header:\n{}",
				screen_text(term)
			);
		}

		/// How one shell says what the lifecycle runs.
		struct Lines {
			/// Prints `P=<PATH> E=<TERN_PATH_PREPEND or UNSET>`.
			path:  &'static str,
			/// Defines `myalias` printing `FROM_ALIAS` (none: the config did).
			alias: Option<&'static str>,
			/// Ends with status 3.
			exit3: &'static str,
			/// Writes `{}` to `received`, then ends with status 42.
			long:  &'static str,
			/// Separates `PATH`'s entries in its output.
			sep:   char,
		}

		fn lifecycle(tag: &str, program: &str, args: &[&str], home: &Path, lines: &Lines) {
			let dir = home.file_name().unwrap().to_string_lossy().into_owned();
			let first_bin = home.join("custom bin");
			fs::create_dir_all(&first_bin).unwrap();
			let acp_args = home.join("acp_args");
			let fake_tern = home.join("fake-tern.cmd");
			fs::write(
				&fake_tern,
				format!("@echo off\r\necho %*>>\"{}\"\r\necho ACP_RAN\r\n", acp_args.display()),
			)
			.unwrap();
			let extra = vec![
				("TERN_PROMPT_ENV".to_owned(), "TERN_TEST_VAR".to_owned()),
				("TERN_TEST_VAR".to_owned(), "hello_env".to_owned()),
				(PATH_PREPEND_ENV.to_owned(), first_bin.to_string_lossy().into_owned()),
			];
			let mut term = spawn(program, args, home, &extra);

			// The first report; the header goes on the prompt's first row,
			// which the shell printed itself.
			let (started, r1) = next_prompt(&mut term);
			assert!(started.is_empty(), "{tag}: {started:?}");
			assert_eq!(r1.v, 2, "{tag}");
			assert_eq!(r1.status, 0, "{tag}");
			assert_eq!(r1.env.get("TERN_TEST_VAR").map(String::as_str), Some("hello_env"), "{tag}");
			assert!(header_above_input(&term, &dir), "{tag}: no header:\n{}", screen_text(&term));
			assert!(
				!screen_text(&term).contains("tbr;"),
				"{tag}: a report shows:\n{}",
				screen_text(&term)
			);

			// The editor draws what is typed on the input row, which is the
			// console host's row too.
			term.write(b"echo VISIBLE");
			assert!(
				pump_until(&mut term, Duration::from_secs(5), |term, _| shows_typed(
					term,
					"echo VISIBLE"
				)),
				"{tag}: typing went elsewhere:\n{}",
				screen_text(&term)
			);
			let (started, _) = timed_submit(&mut term, "");
			assert_eq!(started, ["echo VISIBLE"], "{tag}");
			let txt = screen_text(&term);
			assert!(txt.contains("❯  echo VISIBLE"), "{tag}: lost the command:\n{txt}");
			assert!(txt.lines().any(|l| l.trim() == "VISIBLE"), "{tag}:\n{txt}");
			assert!(header_above_input(&term, &dir), "{tag}:\n{txt}");

			// A clear redraws the prompt under a fresh header at the top.
			clear(tag, &mut term, &dir);
			term.write(b"echo AFTER_CLEAR");
			assert!(
				pump_until(&mut term, Duration::from_secs(5), |term, _| shows_typed(
					term,
					"echo AFTER_CLEAR"
				)),
				"{tag}: typing after the clear went elsewhere:\n{}",
				screen_text(&term)
			);
			let (started, _) = timed_submit(&mut term, "");
			assert_eq!(started, ["echo AFTER_CLEAR"], "{tag}");

			// PATH: TERN_PATH_PREPEND's folder first, the variable gone.
			let (started, r2) = timed_submit(&mut term, lines.path);
			assert_eq!(started, [lines.path], "{tag}");
			assert_eq!(r2.status, 0, "{tag}");
			let txt = screen_text(&term);
			let want = format!("P={}{}", first_bin.display(), lines.sep);
			assert!(txt.contains(&want), "{tag}: expected {want:?} in:\n{txt}");
			assert!(txt.contains("E=UNSET"), "{tag}: TERN_PATH_PREPEND leaked:\n{txt}");

			// Aliases reach Tern and expand as the shell's own.
			if let Some(define) = lines.alias {
				let (_, r) = timed_submit(&mut term, define);
				let aliases = r.aliases.as_ref().expect("changed aliases are sent");
				assert!(
					aliases
						.get("myalias")
						.is_some_and(|b| b.contains("FROM_ALIAS")),
					"{tag}: {aliases:?}"
				);
			} else {
				let aliases = r1.aliases.as_ref().expect("aliases sent on first prompt");
				assert!(
					aliases
						.get("myalias")
						.is_some_and(|b| b.contains("FROM_ALIAS")),
					"{tag}: {aliases:?}"
				);
			}
			let (started, _) = timed_submit(&mut term, "myalias");
			assert_eq!(started, ["myalias"], "{tag}");
			assert!(
				screen_text(&term).lines().any(|l| l.trim() == "FROM_ALIAS"),
				"{tag}: alias did not expand:\n{}",
				screen_text(&term)
			);

			// A rewrite runs Tern's command; the screen, the start mark and
			// the history keep what was typed.
			let surfaces = term.screen().surface_env();
			term
				.screen_mut()
				.set_surface_env(crate::SurfaceEnv { enabled: true, ..surfaces });
			term
				.screen_mut()
				.set_command_options(crate::command::ResolveOptions {
					acp_exe: Some(fake_tern.to_string_lossy().into_owned()),
					..crate::command::ResolveOptions::default()
				});
			let (started, r4) = timed_submit(&mut term, "claude hi there");
			assert_eq!(started, ["claude hi there"], "{tag}");
			assert_eq!(r4.status, 0, "{tag}");
			// cmd echoes the arguments as they were quoted (nu quotes `=`).
			let args_seen = fs::read_to_string(&acp_args)
				.unwrap_or_default()
				.replace('"', "");
			assert!(args_seen.contains("acp --typed=claude hi there"), "{tag}: {args_seen:?}");
			let txt = screen_text(&term);
			assert!(txt.contains("ACP_RAN"), "{tag}: {txt}");
			assert!(txt.contains("❯  claude hi there"), "{tag}: {txt}");
			assert!(!txt.contains("--typed"), "{tag}: displayed the rewrite:\n{txt}");
			term.write(b"\x1b[A");
			let (started, _) = timed_submit(&mut term, "");
			assert_eq!(started, ["claude hi there"], "{tag}: history lost the typed line");
			assert_eq!(
				fs::read_to_string(&acp_args)
					.unwrap()
					.matches("--typed=claude")
					.count(),
				2,
				"{tag}"
			);
			term
				.screen_mut()
				.set_command_options(crate::command::ResolveOptions::default());

			// A question goes to Ask: nothing runs, the editor goes on.
			let question = "? why is the sky blue";
			term.write(question.as_bytes());
			term.write(b"\r");
			let (mut asked, mut ran) = (false, Vec::new());
			assert!(
				pump_until(&mut term, Duration::from_secs(10), |term, events| {
					for event in events.drain(..) {
						match event {
							Event::BridgeAccept(line) => asked |= line == question,
							Event::CommandStarted { cmdline } => ran.push(cmdline),
							_ => {},
						}
					}
					asked && term.screen().bridge_ready()
				}),
				"{tag}: question not accepted:\n{}",
				screen_text(&term)
			);
			pump_until(&mut term, Duration::from_millis(500), |_, events| {
				for event in events.drain(..) {
					if let Event::CommandStarted { cmdline } = event {
						ran.push(cmdline);
					}
				}
				false
			});
			assert!(ran.is_empty(), "{tag}: a question ran {ran:?}");
			let (started, _) = timed_submit(&mut term, "echo AFTER_ASK");
			assert_eq!(started, ["echo AFTER_ASK"], "{tag}: the question stayed in the editor");

			// Status, and a blank Enter: nothing runs, the status stays, the
			// blank line keeps its row and the next prompt starts below it.
			clear(tag, &mut term, &dir);
			let (_, r5) = timed_submit(&mut term, lines.exit3);
			assert_eq!(r5.status, 3, "{tag}");
			let before = term.screen().input_start().expect("input row");
			let (started, r6) = timed_submit(&mut term, "");
			assert!(started.is_empty(), "{tag}: blank Enter ran {started:?}");
			assert_eq!(r6.status, 3, "{tag}: blank Enter lost the status");
			assert!(
				pump_until(&mut term, Duration::from_secs(5), |term, _| {
					term.screen().input_start() == Some((before.0 + 2, before.1))
				}),
				"{tag}: blank Enter must move two rows from {before:?}, input at {:?}, cursor at \
				 {:?}:\n{}",
				term.screen().input_start(),
				term.screen().cursor(),
				screen_text(&term)
			);
			assert_eq!(row_text(&term, before.0).trim(), "❯", "{tag}");
			assert!(header_above_input(&term, &dir), "{tag}");

			// Typeahead: two lines in one write run in order.
			term.write(b"echo TA_ONE\recho TA_TWO\r");
			let (started, _) = prompts(&mut term, 2);
			assert_eq!(started, ["echo TA_ONE", "echo TA_TWO"], "{tag}");
			let txt = screen_text(&term);
			let one = txt.lines().position(|l| l.trim() == "TA_ONE");
			let two = txt.lines().position(|l| l.trim() == "TA_TWO");
			assert!(one.is_some() && one < two, "{tag}: typeahead out of order:\n{txt}");

			// A long line runs intact.
			let payload = format!("prefix{}終suffix", "x".repeat(4608));
			let line = lines.long.replace("{}", &payload);
			let (started, r7) = submit(&mut term, &line);
			assert_eq!(started, [line.as_str()], "{tag}: lost the long line");
			assert_eq!(r7.status, 42, "{tag}: lost the end of the long line");
			let received = fs::read_to_string(home.join("received")).unwrap_or_default();
			assert_eq!(received.trim_start_matches('\u{feff}'), payload, "{tag}");

			// Leaving: the shell's own prompt and marks take over, on the
			// input row; the header's row stays.
			let leave = term.screen().bridge_leave_frame();
			term.write(&leave);
			assert!(
				pump_until(&mut term, Duration::from_secs(10), |term, _| {
					!term.screen().bridge_active()
						&& (0..term.screen().rows())
							.any(|row| term.screen().prompt_mark(row) == Prompt::Start)
				}),
				"{tag}: failed to leave to raw mode:\n{}",
				screen_text(&term)
			);
			term.write(b"echo IN_RAW_NOW\r");
			let mut raw_started = false;
			assert!(
				pump_until(&mut term, Duration::from_secs(10), |term, events| {
					raw_started |= events
						.drain(..)
						.any(|e| matches!(e, Event::CommandStarted { .. }));
					raw_started && screen_text(term).lines().any(|l| l.trim() == "IN_RAW_NOW")
				}),
				"{tag}: raw mode command failed:\n{}",
				screen_text(&term)
			);
			let txt = screen_text(&term);
			assert!(
				!txt.contains('\u{1e}') && !txt.contains("tbr;"),
				"{tag}: frame text shows:\n{txt}"
			);
			assert!(!term.screen().bridge_active(), "{tag}");
		}

		const POWERSHELL: Lines = Lines {
			path:  r#"Write-Output "P=$env:PATH E=$(if ($env:TERN_PATH_PREPEND) { 'SET' } else { 'UNSET' })""#,
			alias: Some("function FROM_ALIAS { 'FROM_ALIAS' }; Set-Alias myalias FROM_ALIAS"),
			exit3: "cmd /c exit 3",
			long:  "Set-Content -NoNewline -Encoding utf8 received '{}'; cmd /c exit 42",
			sep:   ';',
		};

		#[test]
		fn pwsh_line() {
			let Some(pwsh) = which("pwsh.exe") else {
				return;
			};
			if !verbatim("pwsh_line") {
				return;
			}
			let home = fresh_home("win-pwsh");
			lifecycle("pwsh", &pwsh, &["-NoLogo"], &home, &POWERSHELL);
			let _ = fs::remove_dir_all(&home);
		}

		#[test]
		fn windows_powershell_line() {
			let Some(powershell) = which("powershell.exe") else {
				return;
			};
			if !verbatim("windows_powershell_line") {
				return;
			}
			let home = fresh_home("win-powershell");
			lifecycle("powershell", &powershell, &["-NoLogo"], &home, &POWERSHELL);
			let _ = fs::remove_dir_all(&home);
		}

		#[test]
		fn powershell_edit_mode_change_keeps_tern_keys() {
			if !verbatim("powershell_edit_mode_change_keeps_tern_keys") {
				return;
			}
			for (tag, exe, mode) in
				[("pwsh", "pwsh.exe", "Emacs"), ("powershell", "powershell.exe", "Vi")]
			{
				let Some(program) = which(exe) else {
					continue;
				};
				let home = fresh_home(&format!("win-{tag}-editmode"));
				let mut term = spawn(&program, &["-NoLogo"], &home, &[]);
				next_prompt(&mut term);
				check_edit_mode_rebinds(tag, &mut term, mode);
				drop(term);
				let _ = fs::remove_dir_all(&home);
			}
		}

		#[test]
		fn nu_line() {
			let Some(nu) = which("nu.exe") else {
				return;
			};
			if !verbatim("nu_line") {
				return;
			}
			let home = fresh_home("win-nu");
			let config = home.join("config.nu");
			fs::write(&config, "$env.config.show_banner = false\nalias myalias = echo FROM_ALIAS\n")
				.unwrap();
			let config = config.to_string_lossy().into_owned();
			let lines = Lines {
				path:  r#"print $"P=($env.PATH | str join ';') E=($env.TERN_PATH_PREPEND? | default UNSET)""#,
				alias: None,
				exit3: "^cmd /c exit 3",
				long:  "'{}' | save -f received; ^cmd /c exit 42",
				sep:   ';',
			};
			lifecycle("nu", &nu, &["--config", &config, "-i"], &home, &lines);
			let _ = fs::remove_dir_all(&home);
		}

		/// Git for Windows' bash (MSYS2), behind the same console host.
		#[test]
		fn git_bash_line() {
			let bash = Path::new(&std::env::var_os("ProgramFiles").unwrap_or_default())
				.join(r"Git\bin\bash.exe");
			if !bash.is_file() || !verbatim("git_bash_line") {
				return;
			}
			let home = fresh_home("win-git-bash");
			let lines = Lines {
				path:  r#"echo "P=$(cygpath -w "${PATH%%:*}");x E=${TERN_PATH_PREPEND:-UNSET}""#,
				alias: Some("alias myalias='echo FROM_ALIAS'"),
				exit3: "sh -c 'exit 3'",
				long:  "printf %s '{}' >received; sh -c 'exit 42'",
				sep:   ';',
			};
			lifecycle("git-bash", &bash.to_string_lossy(), &[], &home, &lines);
			let _ = fs::remove_dir_all(&home);
		}

		/// Runs `line` in a shell that keeps its own prompt and waits for
		/// `want` on a row of its own: no report, no frame, no APC text.
		fn runs_raw(tag: &str, term: &mut Terminal, line: &str, want: &str) {
			let mut reports = 0;
			assert!(
				pump_until(term, Duration::from_secs(20), |term, events| {
					reports += events
						.drain(..)
						.filter(|e| matches!(e, Event::BridgeReady(_)))
						.count();
					screen_text(term).trim_end().ends_with('>')
						|| (0..term.screen().rows())
							.any(|row| term.screen().prompt_mark(row) == Prompt::Start)
				}),
				"{tag}: no prompt:\n{}",
				screen_text(term)
			);
			term.write(line.as_bytes());
			term.write(b"\r");
			assert!(
				pump_until(term, Duration::from_secs(10), |term, events| {
					reports += events
						.drain(..)
						.filter(|e| matches!(e, Event::BridgeReady(_)))
						.count();
					screen_text(term).lines().any(|l| l.trim() == want)
				}),
				"{tag}: {line:?} did not run:\n{}",
				screen_text(term)
			);
			let txt = screen_text(term);
			assert_eq!(reports, 0, "{tag}: native prompt reports");
			assert!(!term.screen().bridge_active(), "{tag}");
			assert!(
				!txt.contains("tbr;") && !txt.contains('\u{1e}'),
				"{tag}: frame text shows:\n{txt}"
			);
		}

		#[test]
		fn cmd_stays_raw() {
			let home = fresh_home("win-cmd");
			let mut term = spawn("cmd.exe", &[], &home, &[]);
			runs_raw("cmd", &mut term, "echo CMD_OK", "CMD_OK");
			// Its directory arrives through its prompt (OSC 9;9).
			let cwd = term.screen().cwd().map(Path::to_path_buf);
			assert!(
				cwd.as_deref()
					.is_some_and(|cwd| cwd.ends_with(home.file_name().unwrap())),
				"cmd: cwd {cwd:?}"
			);
			let _ = fs::remove_dir_all(&home);
		}

		#[test]
		fn xonsh_stays_raw() {
			let Some(xonsh) = which("xonsh.exe") else {
				return;
			};
			let home = fresh_home("win-xonsh");
			let mut term = spawn(&xonsh, &[], &home, &[]);
			runs_raw("xonsh", &mut term, "echo XONSH_OK", "XONSH_OK");
			let _ = fs::remove_dir_all(&home);
		}

		/// Windows' own pseudoconsole: the shell keeps its own prompt, and
		/// no report shows as text.
		#[test]
		fn system_conpty_keeps_the_shells_own_prompt() {
			if conpty::passes_strings() {
				return;
			}
			let Some(powershell) = which("powershell.exe") else {
				return;
			};
			let home = fresh_home("win-system-conpty");
			let mut term = spawn(&powershell, &["-NoLogo"], &home, &[]);
			runs_raw("powershell", &mut term, "echo SYSTEM_OK", "SYSTEM_OK");
			let _ = fs::remove_dir_all(&home);
		}
	}
}
