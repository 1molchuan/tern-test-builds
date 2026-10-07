//! The environment local panes start from: a fresh login's, whoever started
//! the process that spawns them.
//!
//! A pane must not see what happened to start Tern: an agent harness's
//! `NO_COLOR`, `CI` and `PAGER=cat`, a devshell's variables. The daemon
//! outlives the window and inherits the environment of whichever process
//! asked for it first, so inheriting is not even deterministic. On Unix a
//! pane starts from the basics a login sets for the user's password-database
//! entry ([`basics`], which remote logins start from too), the shell Tern
//! runs as `SHELL`, and the session variables in [`KEPT`] read from this
//! process. Windows panes inherit this process's environment.
//!
//! `PATH` is [`DEFAULT_PATH`] for an interactive login shell, which builds
//! its own from the system's and the user's startup files (a longer one would
//! come back with their entries twice). Anything else gets the `PATH` and the
//! XDG base directories ([`CAPTURED_VARS`]) an interactive login shell builds
//! ([`login_vars`]), and lacks those it unsets or empties: the ones a pane's
//! prompt has: a program run directly, a shell named without a path, and a
//! login shell running a command (`tern new -- COMMAND` is `$SHELL -l -c
//! COMMAND`), which reads the profile but not `.zshrc` and the like, where
//! installers such as bun's put their directories (entries the profile adds
//! may then come twice); omp, for one, keeps its data under
//! `$XDG_DATA_HOME/omp` when that is set. It is asked for once, and again
//! until it answers ([`direct`]).
//!
//! On macOS a packaged Tern's panes have its bundle's `Contents/MacOS` at
//! the end of `PATH` ([`own_bin`]), so `tern` runs in them even when no
//! folder on the login shell's `PATH` took the command-line link
//! (`crate::firstrun`); the login shell asked for its `PATH` never sees it.

#[cfg(unix)]
use std::{
	ffi::{CStr, CString},
	io::{self, Read as _},
	os::unix::process::CommandExt as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	sync::{
		LazyLock, OnceLock,
		atomic::{AtomicBool, Ordering},
	},
	thread,
	time::{Duration, Instant},
};

/// `PATH` of a fresh login (session modules and the login shell's profile
/// extend it).
#[cfg(unix)]
pub const DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// Variables a local pane keeps from this process's environment: locale and
/// time zone, the per-user temporary directory, the SSH agent, the macOS
/// session (`__CF_USER_TEXT_ENCODING`, `COMMAND_MODE`), what shell
/// integration reads (`ZDOTDIR`, `XDG_DATA_DIRS`, `TERMINFO_DIRS`), the
/// user's XDG base directories, the desktop session (X11, Wayland, D-Bus) and
/// the relocations Tern itself honors (its settings directory and daemon
/// socket).
#[cfg(unix)]
const KEPT: [&str; 21] = [
	"LANG",
	"TZ",
	"TMPDIR",
	"SSH_AUTH_SOCK",
	"__CF_USER_TEXT_ENCODING",
	"COMMAND_MODE",
	"ZDOTDIR",
	"XDG_DATA_DIRS",
	"XDG_CONFIG_HOME",
	"XDG_DATA_HOME",
	"XDG_STATE_HOME",
	"XDG_CACHE_HOME",
	"TERMINFO_DIRS",
	"DISPLAY",
	"WAYLAND_DISPLAY",
	"XDG_RUNTIME_DIR",
	"XDG_CURRENT_DESKTOP",
	"XDG_CONFIG_DIRS",
	"DBUS_SESSION_BUS_ADDRESS",
	crate::settings::CONFIG_DIR_ENV,
	crate::daemon::SOCKET_ENV,
];

/// Prefixes of the variable families a local pane keeps ([`KEPT`]): the
/// locale categories, the macOS XPC session and the desktop session.
#[cfg(unix)]
const KEPT_PREFIXES: [&str; 3] = ["LC_", "XPC_", "XDG_SESSION_"];

/// How long the login shell gets to report its `PATH` the first time
/// ([`direct`]), which the program asking waits for.
#[cfg(unix)]
const FIRST_CAPTURE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long the login shell gets to report its `PATH` when asked again in
/// the background ([`direct`]), which nothing waits for.
#[cfg(unix)]
const RETRY_CAPTURE_TIMEOUT: Duration = Duration::from_secs(10);

/// What a pane running anything but an interactive login shell takes from
/// one ([`direct`]): `PATH` first, then the XDG base directories its startup
/// files may set or unset.
#[cfg(unix)]
const CAPTURED_VARS: [&str; 5] =
	["PATH", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME"];

/// Brackets the environment the login shell prints ([`login_vars`]), apart
/// from whatever its startup files print.
#[cfg(unix)]
const MARK: &str = "__tern_login_env__";

/// A login shell pane's environment ([`local`]).
#[cfg(unix)]
static LOGIN: LazyLock<Vec<(String, String)>> = LazyLock::new(local);

/// [`LOGIN`] with the [`CAPTURED_VARS`] the login shell answered with
/// ([`direct`], [`captured`]).
#[cfg(unix)]
static CAPTURED: OnceLock<Vec<(String, String)>> = OnceLock::new();

/// A local user, from the password database.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Account {
	/// Login name.
	pub name:  String,
	/// User id.
	pub uid:   libc::uid_t,
	/// Primary group id.
	pub gid:   libc::gid_t,
	/// Home directory.
	pub home:  PathBuf,
	/// Login shell.
	pub shell: PathBuf,
}

#[cfg(unix)]
impl Account {
	/// The user named `name`.
	pub(crate) fn lookup(name: &str) -> Option<Self> {
		let name = CString::new(name).ok()?;
		// SAFETY: getpwnam_r fills `pw` from `buf`, both valid for the
		// call; `result` says whether it found an entry.
		Self::read(|pw, buf, len, result| unsafe {
			libc::getpwnam_r(name.as_ptr(), pw, buf, len, result)
		})
	}

	/// The user this process runs as.
	pub(crate) fn current() -> Option<Self> {
		// SAFETY: as in `lookup`.
		Self::read(|pw, buf, len, result| unsafe {
			libc::getpwuid_r(libc::geteuid(), pw, buf, len, result)
		})
	}

	/// Runs a `getpw*_r` call, growing its buffer as it asks.
	fn read(
		call: impl Fn(
			*mut libc::passwd,
			*mut libc::c_char,
			libc::size_t,
			*mut *mut libc::passwd,
		) -> libc::c_int,
	) -> Option<Self> {
		let mut len = 1024;
		loop {
			let mut buf = vec![libc::c_char::default(); len];
			// SAFETY: passwd is plain data; zeroes are a valid empty entry.
			let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
			let mut result = std::ptr::null_mut();
			let rc = call(&raw mut pw, buf.as_mut_ptr(), len, &raw mut result);
			if rc == libc::ERANGE && len < 1 << 20 {
				len *= 4;
				continue;
			}
			if rc != 0 || result.is_null() {
				return None;
			}
			// SAFETY: on success every string field points into `buf`.
			let text =
				|p: *const libc::c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
			return Some(Self {
				name:  text(pw.pw_name),
				uid:   pw.pw_uid,
				gid:   pw.pw_gid,
				home:  PathBuf::from(text(pw.pw_dir)),
				shell: PathBuf::from(if pw.pw_shell.is_null() {
					String::from("/bin/sh")
				} else {
					text(pw.pw_shell)
				}),
			});
		}
	}
}

/// The variables every login of `account` sets: `HOME`, `USER`, `LOGNAME`,
/// `SHELL`, `PATH` ([`DEFAULT_PATH`]) and `MAIL`.
#[cfg(unix)]
pub(crate) fn basics(account: &Account) -> Vec<(String, String)> {
	vec![
		(String::from("HOME"), account.home.to_string_lossy().into_owned()),
		(String::from("USER"), account.name.clone()),
		(String::from("LOGNAME"), account.name.clone()),
		(String::from("SHELL"), account.shell.to_string_lossy().into_owned()),
		(String::from("PATH"), String::from(DEFAULT_PATH)),
		(String::from("MAIL"), format!("/var/mail/{}", account.name)),
	]
}

/// The environment a local pane running `program` with `args` starts from.
///
/// See the [module docs](self); `None` inherits this process's (Windows).
/// The first program that is not an interactive login shell named by path
/// waits for [`login_vars`] ([`direct`]) unless [`warm`] has had it asked.
#[cfg(unix)]
pub fn pane(program: &str, args: &[&str]) -> Option<&'static [(String, String)]> {
	let prompt = Path::new(program).is_absolute()
		&& args
			.first()
			.is_some_and(|flag| matches!(*flag, "-l" | "--login"))
		&& !args.contains(&"-c");
	let env = if prompt { LOGIN.as_slice() } else { direct() };
	#[cfg(target_os = "macos")]
	let env = with_own_bin(env);
	Some(env)
}

/// `env` ([`LOGIN`] or [`CAPTURED`]) with [`own_bin`] at the end of its
/// `PATH`.
#[cfg(target_os = "macos")]
fn with_own_bin(env: &'static [(String, String)]) -> &'static [(String, String)] {
	/// [`LOGIN`] with it.
	static LOGIN_OWN: LazyLock<Vec<(String, String)>> =
		LazyLock::new(|| own_bin().map_or_else(|| LOGIN.clone(), |dir| path_ending(&LOGIN, dir)));
	/// [`CAPTURED`] with it, once the login shell has answered.
	static CAPTURED_OWN: OnceLock<Vec<(String, String)>> = OnceLock::new();
	let Some(dir) = own_bin() else {
		return env;
	};
	if std::ptr::eq(env, LOGIN.as_slice()) {
		return LOGIN_OWN.as_slice();
	}
	CAPTURED_OWN.get_or_init(|| path_ending(env, dir))
}

/// The folder of a packaged macOS Tern's executable (`…/Tern.app/Contents/
/// MacOS`); `None` for a development build or outside a bundle.
#[cfg(target_os = "macos")]
fn own_bin() -> Option<&'static str> {
	static DIR: LazyLock<Option<String>> = LazyLock::new(|| {
		crate::commit()?;
		let exe = std::fs::canonicalize(std::env::current_exe().ok()?).ok()?;
		let dir = exe.parent().filter(|dir| dir.ends_with("Contents/MacOS"))?;
		dir.to_str().map(str::to_owned)
	});
	DIR.as_deref()
}

/// `env` with `dir` at the end of its `PATH`, unless it is on it already.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn path_ending(env: &[(String, String)], dir: &str) -> Vec<(String, String)> {
	let mut env = env.to_vec();
	let path = env
		.iter()
		.find(|(key, _)| key == "PATH")
		.map_or("", |(_, path)| path.as_str());
	if !path.split(':').any(|entry| entry == dir) {
		let path = if path.is_empty() {
			dir.to_owned()
		} else {
			format!("{path}:{dir}")
		};
		set(&mut env, "PATH", path);
	}
	env
}

/// The `PATH` an interactive login shell builds ([`login_vars`]): where a
/// pane's prompt finds programs. `None` while the login shell has not
/// answered; asks and waits as [`direct`] does.
#[cfg(unix)]
pub fn shell_path() -> Option<&'static str> {
	direct();
	CAPTURED
		.get()?
		.iter()
		.find(|(key, _)| key == "PATH")
		.map(|(_, path)| path.as_str())
}

/// Has the login shell asked for its `PATH` ([`direct`]) in the background,
/// so the first pane running a command need not wait for it. The daemon calls
/// it as it starts.
#[cfg(unix)]
pub fn warm() {
	let warm = thread::Builder::new()
		.name("tern-login-path-warm".into())
		.spawn(|| {
			direct();
		});
	if let Err(error) = warm {
		tracing::warn!(error = %error, "cannot start login environment capture");
	}
}

/// The environment of a pane running anything but an interactive login
/// shell: a login shell's ([`LOGIN`]) with the `PATH` and XDG base
/// directories an interactive login builds ([`login_vars`]).
///
/// The first ask waits for the login shell, up to [`FIRST_CAPTURE_TIMEOUT`];
/// so do asks made meanwhile. Until one answers, every later ask gets
/// [`LOGIN`] at once and has the login shell asked again in the background,
/// one at a time, for up to [`RETRY_CAPTURE_TIMEOUT`]. Once one answers, its
/// `PATH` is kept for the life of the process.
#[cfg(unix)]
fn direct() -> &'static [(String, String)] {
	/// Set once the first ask has been made, which the asks during it wait for.
	static FIRST: OnceLock<()> = OnceLock::new();
	/// Whether the login shell is being asked again in the background.
	static RETRYING: AtomicBool = AtomicBool::new(false);

	/// Asks the login shell for [`CAPTURED_VARS`], keeping its answer.
	fn capture(timeout: Duration) {
		if let Some(vars) = login_vars(crate::profile::shell(), &LOGIN, timeout) {
			let _ = CAPTURED.set(captured(LOGIN.clone(), vars));
		}
	}

	FIRST.get_or_init(|| capture(FIRST_CAPTURE_TIMEOUT));
	if let Some(env) = CAPTURED.get() {
		return env;
	}
	if !RETRYING.swap(true, Ordering::AcqRel) {
		let retry = thread::Builder::new()
			.name("tern-login-path-retry".into())
			.spawn(|| {
				capture(RETRY_CAPTURE_TIMEOUT);
				RETRYING.store(false, Ordering::Release);
			});
		if let Err(error) = retry {
			tracing::warn!(error = %error, "cannot start login environment retry");
			RETRYING.store(false, Ordering::Release);
		}
	}
	LOGIN.as_slice()
}

/// The environment a local pane running `program` with `args` starts from;
/// `None` inherits this process's (Windows).
#[cfg(not(unix))]
pub fn pane(_program: &str, _args: &[&str]) -> Option<&'static [(String, String)]> {
	None
}

/// A login shell pane's environment: this user's [`basics`] (what this
/// process was told when the password database has no entry), the shell
/// panes run as `SHELL`, and the [`KEPT`] variables of this process.
#[cfg(unix)]
fn local() -> Vec<(String, String)> {
	let mut env = Account::current().map_or_else(
		|| {
			let told = ["HOME", "USER", "LOGNAME"]
				.into_iter()
				.filter_map(|key| Some((key.to_owned(), std::env::var(key).ok()?)));
			told
				.chain([(String::from("PATH"), String::from(DEFAULT_PATH))])
				.collect()
		},
		|account| basics(&account),
	);
	set(&mut env, "SHELL", crate::profile::shell().to_owned());
	env.extend(
		std::env::vars_os()
			.filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
			.filter(|(key, _)| {
				KEPT.contains(&key.as_str()) || KEPT_PREFIXES.iter().any(|p| key.starts_with(p))
			}),
	);
	env
}

/// The [`CAPTURED_VARS`] `shell` has as an interactive login shell started
/// with `env`, `None` for those it lacks or has empty: what `env -0` prints
/// between [`MARK`] lines through `-l -i -c`, so what its startup files print
/// is left out ([`marked`]). `None` when it fails, prints no `PATH` or takes
/// longer than `timeout`.
///
/// The shell runs in a session of its own, without a terminal to take over
/// when Tern has one. Once it has answered or run out of time, it goes with
/// everything left in its session: its logout files, and what its startup
/// files left running, which could hold the output open.
#[cfg(unix)]
fn login_vars(
	shell: &str,
	env: &[(String, String)],
	timeout: Duration,
) -> Option<Vec<(&'static str, Option<String>)>> {
	let _span = tracing::debug_span!("login_environment").entered();
	let started = Instant::now();
	let home = env
		.iter()
		.find(|(key, _)| key == "HOME")
		.map(|(_, home)| home.as_str())
		.filter(|home| Path::new(home).is_dir())
		.unwrap_or("/");
	// One line POSIX shells, fish and nu all run: `;` and single quotes, no
	// `||` or `$`, and no command that fails (which ends it under `set -e`
	// and in nu) as a variable the shell lacks is just not printed. `env` by
	// path so no alias or builtin stands in; `-0` ends each entry with a NUL
	// so a value keeps its newlines.
	let script = format!("printf '{MARK}\\n'; /usr/bin/env -0; printf '{MARK}\\n'");
	let mut command = Command::new(shell);
	command
		.args(["-l", "-i", "-c", &script])
		.env_clear()
		.envs(env.iter().map(|(key, value)| (key, value)))
		.current_dir(home)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null());
	// SAFETY: setsid is async-signal-safe and touches no memory of this
	// process, so it may run between fork and exec.
	unsafe {
		command.pre_exec(|| {
			if libc::setsid() < 0 {
				return Err(io::Error::last_os_error());
			}
			Ok(())
		});
	}
	let mut child = command
		.spawn()
		.inspect_err(|error| {
			tracing::warn!(error = %error, "cannot start login environment capture");
		})
		.ok()?;
	let (tx, rx) = crossbeam_channel::bounded(1);
	let reader = child.stdout.take().map(|mut stdout| {
		thread::Builder::new()
			.name("tern-login-path".into())
			.spawn(move || {
				let mut out = Vec::new();
				let mut chunk = [0; 4096];
				let vars = loop {
					match stdout.read(&mut chunk) {
						Ok(0) => break None,
						Ok(read) => {
							out.extend_from_slice(&chunk[..read]);
							if let Some(vars) = marked(&out) {
								break Some(vars);
							}
						},
						Err(error) if error.kind() == io::ErrorKind::Interrupted => {},
						Err(error) => {
							tracing::warn!(error = %error, "cannot read login environment capture");
							break None;
						},
					}
				};
				let _ = tx.send(vars);
			})
	});
	let vars = match reader {
		Some(Ok(_)) => rx.recv_timeout(timeout).ok().flatten(),
		Some(Err(error)) => {
			tracing::warn!(error = %error, "cannot start login environment reader");
			None
		},
		None => None,
	};
	if let Ok(pid) = libc::pid_t::try_from(child.id()) {
		// SAFETY: signals the child's own session's process group, which it
		// leads until reaped below.
		unsafe { libc::kill(-pid, libc::SIGKILL) };
	}
	let _ = child.wait();
	tracing::debug!(
		elapsed = ?started.elapsed(),
		success = vars.is_some(),
		"login environment capture ended"
	);
	if vars.is_none() {
		tracing::warn!("login environment capture failed or timed out");
	}
	vars
}

/// The [`CAPTURED_VARS`] in the environment `env -0` printed after the first
/// [`MARK`] line in `out`, `None` for those it lacks or has empty, once the
/// closing mark is in and `PATH` (the first) is not empty.
///
/// Each `KEY=value` entry ends with a NUL, which no value holds, so a value
/// keeps its newlines and spaces and the closing mark is the first entry that
/// starts with a mark line.
#[cfg(unix)]
fn marked(out: &[u8]) -> Option<Vec<(&'static str, Option<String>)>> {
	let mark = MARK.as_bytes();
	let is_mark = |line: &[u8]| {
		line
			.strip_prefix(mark)
			.is_some_and(|rest| rest.starts_with(b"\n"))
	};
	let open = out.windows(mark.len() + 1).position(is_mark)?;
	let mut vars: Vec<_> = CAPTURED_VARS.into_iter().map(|key| (key, None)).collect();
	for entry in out[open + mark.len() + 1..].split(|&byte| byte == 0) {
		if is_mark(entry) {
			vars[0].1.as_ref()?;
			return Some(vars);
		}
		let Some(eq) = entry.iter().position(|&byte| byte == b'=') else {
			continue;
		};
		let (key, value) = (&entry[..eq], &entry[eq + 1..]);
		if let Some(var) = vars.iter_mut().find(|(name, _)| name.as_bytes() == key) {
			var.1 = (!value.is_empty()).then(|| String::from_utf8_lossy(value).into_owned());
		}
	}
	None
}

/// `env` with the [`CAPTURED_VARS`] a login shell answered with
/// ([`login_vars`]): those it has set, those it lacks removed, so a value
/// this process passed on does not outlive the shell unsetting it.
#[cfg(unix)]
fn captured(
	mut env: Vec<(String, String)>,
	vars: Vec<(&'static str, Option<String>)>,
) -> Vec<(String, String)> {
	for (key, value) in vars {
		match value {
			Some(value) => set(&mut env, key, value),
			None => env.retain(|(existing, _)| existing != key),
		}
	}
	env
}

/// Sets `key` in `env`, replacing an earlier entry with the same key.
#[cfg(unix)]
fn set(env: &mut Vec<(String, String)>, key: &str, value: String) {
	match env.iter_mut().find(|(existing, _)| existing == key) {
		Some(entry) => entry.1 = value,
		None => env.push((key.to_owned(), value)),
	}
}

#[cfg(all(test, unix))]
mod tests {
	use super::*;

	/// A home holding `files` (name, contents) and the environment a capture
	/// in it starts from; `None` without `/bin/zsh`.
	fn zsh_home(name: &str, files: &[(&str, &str)]) -> Option<(PathBuf, Vec<(String, String)>)> {
		if !Path::new("/bin/zsh").exists() {
			return None;
		}
		let home = std::env::temp_dir().join(format!("tern-login-{name}-{}", std::process::id()));
		std::fs::create_dir_all(&home).unwrap();
		for (file, contents) in files {
			std::fs::write(home.join(file), contents).unwrap();
		}
		let env = vec![
			(String::from("HOME"), home.display().to_string()),
			(String::from("PATH"), String::from(DEFAULT_PATH)),
		];
		Some((home, env))
	}

	/// The captured `key`, `None` when `vars` lacks it.
	fn var<'a>(vars: &'a [(&str, Option<String>)], key: &str) -> Option<&'a str> {
		vars
			.iter()
			.find(|(name, _)| *name == key)
			.and_then(|(_, value)| value.as_deref())
	}

	#[test]
	fn the_path_and_xdg_dirs_come_from_zshrc_too_without_what_startup_files_print() {
		let Some((home, env)) = zsh_home("zshrc", &[
			(".zprofile", "echo profile says hi\n"),
			(
				".zshrc",
				"echo zshrc banner\nexport PATH=\"$HOME/rc-bin:$PATH\"\nexport \
				 XDG_DATA_HOME=\"$HOME/data\"\n",
			),
			(".zlogout", "echo bye\n"),
		]) else {
			return;
		};
		let vars = login_vars("/bin/zsh", &env, Duration::from_secs(10));
		std::fs::remove_dir_all(&home).unwrap();
		let vars = vars.expect("the shell answers");
		let path = vars[0].1.as_deref().expect("a PATH");
		assert_eq!(vars[0].0, "PATH");
		assert!(path.starts_with(&format!("{}/rc-bin:", home.display())), "{path}");
		assert!(!path.contains(char::is_whitespace), "{path}");
		// omp keeps its data under `$XDG_DATA_HOME/omp` when the shell sets it.
		assert_eq!(vars[1..], [
			("XDG_CONFIG_HOME", None),
			("XDG_DATA_HOME", Some(format!("{}/data", home.display()))),
			("XDG_STATE_HOME", None),
			("XDG_CACHE_HOME", None),
		]);
	}

	#[test]
	fn a_strict_profile_lacking_xdg_dirs_still_answers() {
		let Some((home, env)) = zsh_home("strict", &[(
			".zshrc",
			"set -e\nexport PATH=\"$HOME/rc-bin:$PATH\"\nexport XDG_STATE_HOME=\"$HOME/state\"\n",
		)]) else {
			return;
		};
		let vars = login_vars("/bin/zsh", &env, Duration::from_secs(10));
		std::fs::remove_dir_all(&home).unwrap();
		let vars = vars.expect("the shell answers despite `set -e`");
		let path = var(&vars, "PATH").expect("a PATH");
		assert!(path.starts_with(&format!("{}/rc-bin:", home.display())), "{path}");
		assert_eq!(var(&vars, "XDG_DATA_HOME"), None);
		assert_eq!(var(&vars, "XDG_CACHE_HOME"), None);
		assert_eq!(var(&vars, "XDG_STATE_HOME"), Some(format!("{}/state", home.display()).as_str()));
	}

	#[test]
	fn what_the_shell_unsets_or_empties_is_gone_and_what_it_sets_wins() {
		let Some((home, mut env)) = zsh_home("unset", &[(
			".zshrc",
			"unset XDG_DATA_HOME\nexport XDG_CONFIG_HOME=\nexport XDG_CACHE_HOME=\"$HOME/cache \"\n",
		)]) else {
			return;
		};
		for (key, value) in [
			("XDG_DATA_HOME", "/stale/data"),
			("XDG_CONFIG_HOME", "/stale/config"),
			("XDG_STATE_HOME", "/kept/state"),
			("XDG_CACHE_HOME", "/stale/cache"),
		] {
			env.push((key.to_owned(), value.to_owned()));
		}
		let vars = login_vars("/bin/zsh", &env, Duration::from_secs(10));
		std::fs::remove_dir_all(&home).unwrap();
		let env = captured(env, vars.expect("the shell answers"));
		let get = |key: &str| env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
		assert_eq!(get("XDG_DATA_HOME"), None, "unset by the shell");
		assert_eq!(get("XDG_CONFIG_HOME"), None, "emptied by the shell");
		assert_eq!(get("XDG_STATE_HOME"), Some("/kept/state"), "left alone by the shell");
		// A directory whose name ends in a space keeps it.
		assert_eq!(get("XDG_CACHE_HOME"), Some(format!("{}/cache ", home.display()).as_str()));
		assert_eq!(env.iter().filter(|(k, _)| k == "PATH").count(), 1);
	}

	#[test]
	fn the_captured_vars_replace_and_remove_the_inherited_ones() {
		let env = vec![
			(String::from("HOME"), String::from("/home/me")),
			(String::from("PATH"), String::from(DEFAULT_PATH)),
			(String::from("XDG_DATA_HOME"), String::from("/stale")),
		];
		let env = captured(env, vec![
			("PATH", Some(String::from("/a:/b"))),
			("XDG_CONFIG_HOME", Some(String::from("/conf"))),
			("XDG_DATA_HOME", None),
			("XDG_STATE_HOME", None),
			("XDG_CACHE_HOME", None),
		]);
		assert_eq!(env, [
			(String::from("HOME"), String::from("/home/me")),
			(String::from("PATH"), String::from("/a:/b")),
			(String::from("XDG_CONFIG_HOME"), String::from("/conf")),
		]);
	}

	#[test]
	fn the_own_bin_ends_the_path_once() {
		let dir = "/Applications/Tern.app/Contents/MacOS";
		let env = vec![
			(String::from("HOME"), String::from("/Users/me")),
			(String::from("PATH"), String::from(DEFAULT_PATH)),
		];
		let own = path_ending(&env, dir);
		assert_eq!(own[0], env[0]);
		assert_eq!(own[1].1, format!("{DEFAULT_PATH}:{dir}"));
		assert_eq!(path_ending(&own, dir), own, "on it already");
		let bare = path_ending(&env[..1], dir);
		assert_eq!(bare[1], (String::from("PATH"), dir.to_owned()));
	}

	#[test]
	fn a_job_holding_the_output_open_does_not_hold_up_the_answer() {
		let Some((home, env)) = zsh_home("job", &[(".zshrc", "sleep 30 &\n")]) else {
			return;
		};
		let started = Instant::now();
		let path = login_vars("/bin/zsh", &env, Duration::from_secs(10));
		let took = started.elapsed();
		std::fs::remove_dir_all(&home).unwrap();
		assert!(path.is_some());
		assert!(took < Duration::from_secs(5), "took {took:?}");
	}

	#[test]
	fn the_vars_count_once_the_closing_mark_is_in() {
		let mark = |text: &str| marked(text.replace('#', MARK).as_bytes());
		assert_eq!(
			mark("motd\n#\nHOME=/h\0XDG_DATA_HOME=/d\0PATH=/a:/b\0XDG_CONFIG_HOME=\0#\nbye\0\n"),
			Some(vec![
				("PATH", Some(String::from("/a:/b"))),
				("XDG_CONFIG_HOME", None),
				("XDG_DATA_HOME", Some(String::from("/d"))),
				("XDG_STATE_HOME", None),
				("XDG_CACHE_HOME", None),
			])
		);
		assert_eq!(mark("motd\n#\nPATH=/a:/b\0XDG_DATA_HOME=/d\0#"), None, "the end may still come");
		assert_eq!(mark("#\nHOME=/h\0PATH=\0#\n"), None, "no PATH");
		let odd = mark("#\nPATH=/a\0F=x\n#\nPATH=/no\0XDG_DATA_HOME= /c=\n/d \0#\n").expect("closed");
		assert_eq!(odd[0].1.as_deref(), Some("/a"), "a mark inside a value closes nothing");
		assert_eq!(odd[2].1.as_deref(), Some(" /c=\n/d "), "only the framing goes");
		assert_eq!(mark("no marks at all\n"), None);
	}
}
