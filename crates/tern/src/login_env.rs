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
//! `PATH` is [`DEFAULT_PATH`] for a login shell, which builds its own from
//! the system's and the user's profiles (a longer one would come back with
//! the profile's entries twice). Anything else (a program run directly, a
//! shell named without a path) gets the `PATH` the login shell builds
//! ([`login_path`], asked once): the one `tern new -- COMMAND` sees through
//! `$SHELL -l -c`.

#[cfg(unix)]
use std::{
	ffi::{CStr, CString},
	io::Read as _,
	os::unix::process::CommandExt as _,
	path::{Path, PathBuf},
	process::{Command, Stdio},
	sync::{LazyLock, mpsc},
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
/// desktop session (X11, Wayland, D-Bus) and the relocations Tern itself
/// honors (its settings directory and daemon socket).
#[cfg(unix)]
const KEPT: [&str; 17] = [
	"LANG",
	"TZ",
	"TMPDIR",
	"SSH_AUTH_SOCK",
	"__CF_USER_TEXT_ENCODING",
	"COMMAND_MODE",
	"ZDOTDIR",
	"XDG_DATA_DIRS",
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

/// How long the login shell gets to report its `PATH` ([`login_path`]).
#[cfg(unix)]
const LOGIN_PATH_TIMEOUT: Duration = Duration::from_secs(3);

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

/// The environment a local pane running `program` with `args` starts from
/// (see the [module docs](self)); `None` inherits this process's (Windows).
/// The first program that is not a login shell named by path waits once
/// for [`login_path`].
#[cfg(unix)]
pub fn pane(program: &str, args: &[&str]) -> Option<&'static [(String, String)]> {
	/// A login shell's.
	static LOGIN: LazyLock<Vec<(String, String)>> = LazyLock::new(local);
	/// Anything else's: the login shell's `PATH`.
	static DIRECT: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
		let mut env = LOGIN.clone();
		if let Some(path) = login_path(crate::profile::shell().0, &env) {
			set(&mut env, "PATH", path);
		}
		env
	});
	let login = Path::new(program).is_absolute()
		&& args
			.first()
			.is_some_and(|flag| matches!(*flag, "-l" | "--login"));
	Some(if login {
		LOGIN.as_slice()
	} else {
		DIRECT.as_slice()
	})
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
	set(&mut env, "SHELL", crate::profile::shell().0.to_owned());
	env.extend(
		std::env::vars_os()
			.filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
			.filter(|(key, _)| {
				KEPT.contains(&key.as_str()) || KEPT_PREFIXES.iter().any(|p| key.starts_with(p))
			}),
	);
	env
}

/// The `PATH` `shell` builds as a login shell started with `env`
/// (`printenv PATH` through `-l -c`, the last line it prints); `None` when it
/// fails or takes longer than [`LOGIN_PATH_TIMEOUT`], which kills it and
/// what it started in its process group.
#[cfg(unix)]
fn login_path(shell: &str, env: &[(String, String)]) -> Option<String> {
	let _span = tracing::debug_span!("login_environment").entered();
	let started = Instant::now();
	let home = env
		.iter()
		.find(|(key, _)| key == "HOME")
		.map(|(_, home)| home.as_str())
		.filter(|home| Path::new(home).is_dir())
		.unwrap_or("/");
	let mut child = Command::new(shell)
		.args(["-l", "-c", "printenv PATH"])
		.env_clear()
		.envs(env.iter().map(|(key, value)| (key, value)))
		.current_dir(home)
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.process_group(0)
		.spawn()
		.inspect_err(|error| {
			tracing::warn!(error = %error, "cannot start login environment capture");
		})
		.ok()?;
	let mut stdout = child.stdout.take()?;
	let (tx, rx) = mpsc::channel();
	thread::Builder::new()
		.name("tern-login-path".into())
		.spawn(move || {
			let mut out = Vec::new();
			if let Err(error) = stdout.read_to_end(&mut out) {
				tracing::warn!(error = %error, "cannot read login environment capture");
			}
			let _ = tx.send(out);
		})
		.inspect_err(|error| {
			tracing::warn!(error = %error, "cannot start login environment reader");
		})
		.ok()?;
	let deadline = Instant::now() + LOGIN_PATH_TIMEOUT;
	let out = rx.recv_timeout(LOGIN_PATH_TIMEOUT).ok();
	// Its output ends when it exits, or what a profile left running holds
	// the pipe: until the deadline to exit, then it and its group go.
	let exited = loop {
		match child.try_wait() {
			Ok(Some(status)) => break status.success(),
			Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
			_ => {
				if let Ok(pid) = libc::pid_t::try_from(child.id()) {
					// SAFETY: signals the child's own process group, which it
					// leads until reaped below.
					unsafe { libc::kill(-pid, libc::SIGKILL) };
				}
				let _ = child.wait();
				break false;
			},
		}
	};
	tracing::debug!(
		elapsed = ?started.elapsed(),
		success = exited,
		"login environment capture ended"
	);
	if !exited {
		tracing::warn!("login environment capture failed or timed out");
		return None;
	}
	let out = String::from_utf8(out?).ok()?;
	out.lines()
		.map(str::trim)
		.rfind(|line| !line.is_empty())
		.map(str::to_owned)
}

/// Sets `key` in `env`, replacing an earlier entry with the same key.
#[cfg(unix)]
fn set(env: &mut Vec<(String, String)>, key: &str, value: String) {
	match env.iter_mut().find(|(existing, _)| existing == key) {
		Some(entry) => entry.1 = value,
		None => env.push((key.to_owned(), value)),
	}
}
