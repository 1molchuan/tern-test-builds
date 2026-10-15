//! Who the process runs as and where a user's files go.
//!
//! The user's name and home, the machine's host name, and an app's
//! configuration, cache, state and runtime directories under each system's
//! conventions (`~/Library` on Apple systems, `%APPDATA%` and
//! `%LOCALAPPDATA%` on Windows, the XDG base directories elsewhere).
//!
//! Directories resolve from an [`Env`]: this process's environment, or
//! another user's login environment (a service finding that user's files).
//!
//! # Example
//! ```ignore
//! let settings = user::Env::current().config_dir("Tern");
//! // macOS: ~/Library/Application Support/Tern, Linux: ~/.config/tern
//! ```

use std::{ffi::OsString, path::PathBuf};

/// Environment variables directories are resolved from.
#[derive(Clone, Copy)]
pub struct Env<'a> {
	/// Reads one variable.
	var: &'a dyn Fn(&str) -> Option<OsString>,
}

/// Where one kind of directory lives on each system.
struct Base {
	/// Folder in `~/Library` (Apple systems).
	library:     &'static str,
	/// Variable naming the base folder on Windows.
	windows:     &'static str,
	/// XDG variable naming the base folder elsewhere.
	xdg:         &'static str,
	/// The XDG base folder, relative to the home directory, when unset.
	xdg_default: &'static str,
}

/// Settings: roam with the user on Windows.
const CONFIG: Base = Base {
	library:     "Application Support",
	windows:     "APPDATA",
	xdg:         "XDG_CONFIG_HOME",
	xdg_default: ".config",
};
/// Caches: disposable, never roam.
const CACHE: Base = Base {
	library:     "Caches",
	windows:     "LOCALAPPDATA",
	xdg:         "XDG_CACHE_HOME",
	xdg_default: ".cache",
};
/// State that outlives a run but stays on this machine (journals, session
/// snapshots).
const STATE: Base = Base {
	library:     "Application Support",
	windows:     "LOCALAPPDATA",
	xdg:         "XDG_STATE_HOME",
	xdg_default: ".local/state",
};

impl<'a> Env<'a> {
	/// The environment `var` reads (another user's login environment, a
	/// test's).
	pub const fn new(var: &'a dyn Fn(&str) -> Option<OsString>) -> Self {
		Self { var }
	}

	/// This process's environment.
	pub fn current() -> Env<'static> {
		static VAR: fn(&str) -> Option<OsString> = |key| std::env::var_os(key);
		Env { var: &VAR }
	}

	/// Variable `key`, when set and non-empty.
	pub fn var(self, key: &str) -> Option<OsString> {
		(self.var)(key).filter(|value| !value.is_empty())
	}

	/// Variable `key` as a path, when set and non-empty.
	pub fn path(self, key: &str) -> Option<PathBuf> {
		self.var(key).map(PathBuf::from)
	}

	/// The user's home directory: `%USERPROFILE%` on Windows, else `$HOME`.
	pub fn home(self) -> Option<PathBuf> {
		self.path(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
	}

	/// Where `app` (its display name, `Tern`) keeps settings:
	/// `~/Library/Application Support/<app>` on Apple systems,
	/// `%APPDATA%\<app>` (roaming) on Windows, else
	/// `$XDG_CONFIG_HOME/<app lowercased>` (`~/.config/tern`).
	pub fn config_dir(self, app: &str) -> Option<PathBuf> {
		self.app_dir(&CONFIG, app)
	}

	/// Where `app` keeps caches: `~/Library/Caches/<app>` on Apple systems,
	/// `%LOCALAPPDATA%\<app>` on Windows, else
	/// `$XDG_CACHE_HOME/<app lowercased>` (`~/.cache/tern`).
	pub fn cache_dir(self, app: &str) -> Option<PathBuf> {
		self.app_dir(&CACHE, app)
	}

	/// Where `app` keeps state that stays on this machine:
	/// `~/Library/Application Support/<app>` on Apple systems,
	/// `%LOCALAPPDATA%\<app>` on Windows, else
	/// `$XDG_STATE_HOME/<app lowercased>` (`~/.local/state/tern`).
	pub fn state_dir(self, app: &str) -> Option<PathBuf> {
		self.app_dir(&STATE, app)
	}

	/// Where `app` writes its logs: `~/Library/Logs/<app>` on Apple systems
	/// (where Console.app looks), `%LOCALAPPDATA%\<app>\Logs` on Windows, else
	/// `$XDG_STATE_HOME/<app lowercased>/logs` (`~/.local/state/tern/logs`).
	pub fn log_dir(self, app: &str) -> Option<PathBuf> {
		if cfg!(any(target_os = "macos", target_os = "ios")) {
			return self
				.home()
				.map(|home| home.join("Library").join("Logs").join(app));
		}
		self
			.state_dir(app)
			.map(|dir| dir.join(if cfg!(windows) { "Logs" } else { "logs" }))
	}

	/// Where `app` keeps sockets and other files that last one login:
	/// `$XDG_RUNTIME_DIR/<app lowercased>`, `None` when unset (always on
	/// Apple systems and Windows).
	pub fn runtime_dir(self, app: &str) -> Option<PathBuf> {
		self
			.xdg("XDG_RUNTIME_DIR")
			.map(|dir| dir.join(app.to_lowercase()))
	}

	/// `$XDG_CONFIG_HOME`, else `~/.config`.
	#[cfg(target_os = "linux")]
	pub fn config_home(self) -> Option<PathBuf> {
		self
			.xdg("XDG_CONFIG_HOME")
			.or_else(|| self.home().map(|home| home.join(".config")))
	}

	/// `$XDG_DATA_HOME`, else `~/.local/share`.
	#[cfg(target_os = "linux")]
	pub fn data_home(self) -> Option<PathBuf> {
		self
			.xdg("XDG_DATA_HOME")
			.or_else(|| self.home().map(|home| home.join(".local/share")))
	}

	/// `app`'s folder in `base`.
	fn app_dir(self, base: &Base, app: &str) -> Option<PathBuf> {
		if cfg!(windows) {
			return self.path(base.windows).map(|dir| dir.join(app));
		}
		if cfg!(any(target_os = "macos", target_os = "ios")) {
			return self
				.home()
				.map(|home| home.join("Library").join(base.library).join(app));
		}
		self
			.xdg(base.xdg)
			.or_else(|| self.home().map(|home| home.join(base.xdg_default)))
			.map(|dir| dir.join(app.to_lowercase()))
	}

	/// XDG base directory variable `key`; the specification ignores
	/// relative paths.
	fn xdg(self, key: &str) -> Option<PathBuf> {
		self.path(key).filter(|dir| dir.is_absolute())
	}
}

/// This process's user's home directory ([`Env::home`]).
pub fn home() -> Option<PathBuf> {
	Env::current().home()
}

/// The name of the user this process runs as: the password database's
/// entry for the effective user, else `$USER`.
#[cfg(unix)]
pub fn name() -> Option<String> {
	// SAFETY: getpwuid returns a pointer into static storage or null; the
	// name is copied out before any other call can overwrite it.
	let entry = unsafe {
		let pw = libc::getpwuid(libc::geteuid());
		(!pw.is_null() && !(*pw).pw_name.is_null()).then(|| {
			std::ffi::CStr::from_ptr((*pw).pw_name)
				.to_string_lossy()
				.into_owned()
		})
	};
	entry.or_else(|| std::env::var("USER").ok().filter(|name| !name.is_empty()))
}

/// The login shell the password database names for the user this process
/// runs as (`None` when it names none). For a program started without
/// `$SHELL` (stencil-term's pseudoterminals), as a login would set it.
#[cfg(unix)]
pub fn shell() -> Option<PathBuf> {
	use std::os::unix::ffi::OsStrExt as _;

	// SAFETY: getpwuid returns a pointer into static storage or null; the
	// shell is copied out before any other call can overwrite it.
	unsafe {
		let pw = libc::getpwuid(libc::geteuid());
		if pw.is_null() || (*pw).pw_shell.is_null() {
			return None;
		}
		let shell = std::ffi::CStr::from_ptr((*pw).pw_shell).to_bytes();
		(!shell.is_empty()).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(shell)))
	}
}

/// The name of the user this process runs as (`%USERNAME%`; `None` in a
/// browser).
#[cfg(not(unix))]
pub fn name() -> Option<String> {
	std::env::var("USERNAME")
		.ok()
		.filter(|name| !name.is_empty())
}

/// This machine's host name as the system reports it (possibly fully
/// qualified: `box.lan`).
///
/// Shells see it as `$HOST`/`$HOSTNAME` and put it in OSC 7, so match those
/// against it; to show people, prefer [`display_host_name`].
#[cfg(unix)]
pub fn host_name() -> Option<String> {
	let mut buf = [0u8; 256];
	// SAFETY: `buf` is writable for its whole length, which is passed.
	if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
		tracing::warn!(error = %std::io::Error::last_os_error(), "cannot read the host name");
		return None;
	}
	let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
	Some(String::from_utf8_lossy(&buf[..len]).into_owned()).filter(|name| !name.is_empty())
}

/// This machine's host name (`%COMPUTERNAME%`; `None` in a browser, which
/// has no machine of its own).
#[cfg(not(unix))]
pub fn host_name() -> Option<String> {
	std::env::var("COMPUTERNAME")
		.ok()
		.filter(|name| !name.is_empty())
}

/// This machine's name for people and identity records: [`host_name`] when
/// it is a DNS name, else on macOS the Bonjour local host name (Sharing
/// settings, `scutil --get LocalHostName`).
///
/// A Unix kernel host name can be any bytes: macOS takes it from DHCP or
/// reverse DNS unless one is set, and a router has handed out `Oï¿½ï¿½qU`.
pub fn display_host_name() -> Option<String> {
	let name = host_name();
	if cfg!(not(unix)) {
		return name;
	}
	name.filter(|name| dns_name(name)).or_else(local_host_name)
}

/// Whether `name` reads as a DNS host name: ASCII letters, digits, `-`, `_`
/// and dots, nothing else.
fn dns_name(name: &str) -> bool {
	!name.is_empty()
		&& name
			.bytes()
			.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The Bonjour local host name (`box` of `box.local`), always a DNS label.
#[cfg(target_os = "macos")]
fn local_host_name() -> Option<String> {
	objc2_system_configuration::SCDynamicStore::local_host_name(None)
		.map(|name| name.to_string())
		.filter(|name| !name.is_empty())
}

/// No system name stands in for a host name that is not a DNS name.
#[cfg(not(target_os = "macos"))]
const fn local_host_name() -> Option<String> {
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	/// An environment holding `pairs`.
	fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<OsString> {
		|key| {
			pairs
				.iter()
				.find(|(k, _)| *k == key)
				.map(|(_, v)| OsString::from(v))
		}
	}

	#[test]
	fn dns_names_exclude_mojibake() {
		for name in ["box", "box.lan", "build_box-2"] {
			assert!(dns_name(name), "{name}");
		}
		for name in ["", "Oï¿½ï¿½qU", "O\u{fffd}qU", "my box", "box\n"] {
			assert!(!dns_name(name), "{name:?}");
		}
	}

	#[test]
	fn app_dirs_follow_the_system() {
		let var = env(&[("HOME", "/home/u"), ("USERPROFILE", r"C:\Users\u")]);
		let env = Env::new(&var);
		let dirs = [
			env.config_dir("Tern"),
			env.cache_dir("Tern"),
			env.state_dir("Tern"),
			env.log_dir("Tern"),
		];
		let expected: [&str; 4] = if cfg!(windows) {
			// No %APPDATA% or %LOCALAPPDATA% set: nothing to resolve.
			assert_eq!(dirs, [None, None, None, None]);
			return;
		} else if cfg!(any(target_os = "macos", target_os = "ios")) {
			[
				"/home/u/Library/Application Support/Tern",
				"/home/u/Library/Caches/Tern",
				"/home/u/Library/Application Support/Tern",
				"/home/u/Library/Logs/Tern",
			]
		} else {
			[
				"/home/u/.config/tern",
				"/home/u/.cache/tern",
				"/home/u/.local/state/tern",
				"/home/u/.local/state/tern/logs",
			]
		};
		assert_eq!(dirs, expected.map(|dir| Some(PathBuf::from(dir))));
	}

	#[test]
	fn xdg_variables_win_unless_relative() {
		if cfg!(any(windows, target_os = "macos", target_os = "ios")) {
			return;
		}
		let var = env(&[
			("HOME", "/home/u"),
			("XDG_CONFIG_HOME", "/cfg"),
			("XDG_CACHE_HOME", "relative"),
			("XDG_STATE_HOME", ""),
			("XDG_RUNTIME_DIR", "/run/user/501"),
		]);
		let env = Env::new(&var);
		assert_eq!(env.config_dir("Tern"), Some(PathBuf::from("/cfg/tern")));
		assert_eq!(env.cache_dir("Tern"), Some(PathBuf::from("/home/u/.cache/tern")));
		assert_eq!(env.state_dir("Tern"), Some(PathBuf::from("/home/u/.local/state/tern")));
		assert_eq!(env.runtime_dir("Tern"), Some(PathBuf::from("/run/user/501/tern")));
	}

	#[test]
	fn no_home_means_no_directories() {
		let var = env(&[("HOME", "")]);
		let env = Env::new(&var);
		assert_eq!((env.home(), env.config_dir("Tern"), env.runtime_dir("Tern")), (None, None, None));
	}
}
