//! Naming a remote host (`user@host:port`) and the hosts a user added
//! (`hosts` in Tern's config directory, one per line).

use std::{
	fmt, io,
	path::{Path, PathBuf},
	str::FromStr,
};

/// The UDP port `tern remote serve` listens on ("TERN" on a phone keypad).
pub const DEFAULT_PORT: u16 = 8376;

/// A remote host: where to connect and, optionally, which local user there
/// to act as (the server picks the policy's default otherwise).
///
/// # Example
/// ```ignore
/// let spec: HostSpec = "root@server:9000".parse()?;
/// assert_eq!((spec.user.as_deref(), spec.host.as_str(), spec.port), (Some("root"), "server", 9000));
/// assert_eq!("server".parse::<HostSpec>()?.to_string(), "server");
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostSpec {
	/// Host name or address (IPv6 without brackets).
	pub host: String,
	/// UDP port.
	pub port: u16,
	/// The local user to act as there.
	pub user: Option<String>,
}

impl HostSpec {
	/// `host:port` (`[v6]:port`): what connecting resolves and what
	/// `known_hosts` pins.
	pub fn authority(&self) -> String {
		if self.host.contains(':') {
			format!("[{}]:{}", self.host, self.port)
		} else {
			format!("{}:{}", self.host, self.port)
		}
	}
}

/// Why a host spec does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
	/// No host name.
	NoHost,
	/// `user@` with nothing before the `@`.
	EmptyUser,
	/// The port is not a number from 1 to 65535.
	BadPort(String),
	/// Whitespace or control characters.
	BadChar,
}

impl fmt::Display for ParseError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::NoHost => f.write_str("no host name"),
			Self::EmptyUser => f.write_str("no user name before @"),
			Self::BadPort(port) => write!(f, "{port:?} is not a port"),
			Self::BadChar => f.write_str("host names have no spaces or control characters"),
		}
	}
}

impl std::error::Error for ParseError {}

impl FromStr for HostSpec {
	type Err = ParseError;

	/// `[user@]host[:port]`, IPv6 hosts in brackets when a port follows
	/// (`[::1]:9000`); the port defaults to [`DEFAULT_PORT`].
	fn from_str(s: &str) -> Result<Self, Self::Err> {
		let s = s.trim();
		if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
			return Err(ParseError::BadChar);
		}
		let (user, rest) = match s.rsplit_once('@') {
			Some(("", _)) => return Err(ParseError::EmptyUser),
			Some((user, rest)) => (Some(user.to_owned()), rest),
			None => (None, s),
		};
		let port = |p: &str| {
			p.parse::<u16>()
				.ok()
				.filter(|&p| p > 0)
				.ok_or_else(|| ParseError::BadPort(p.to_owned()))
		};
		let (host, port) = if let Some(bracketed) = rest.strip_prefix('[') {
			let (host, after) = bracketed.split_once(']').ok_or(ParseError::NoHost)?;
			match after.strip_prefix(':') {
				Some(p) => (host, port(p)?),
				None if after.is_empty() => (host, DEFAULT_PORT),
				None => return Err(ParseError::BadPort(after.to_owned())),
			}
		} else {
			match rest.rsplit_once(':') {
				// A bare IPv6 address has several colons and no port.
				Some((host, p)) if !host.contains(':') => (host, port(p)?),
				_ => (rest, DEFAULT_PORT),
			}
		};
		if host.is_empty() {
			return Err(ParseError::NoHost);
		}
		Ok(Self { host: host.to_owned(), port, user })
	}
}

impl fmt::Display for HostSpec {
	/// The shortest form that parses back: `user@host`, the port only when
	/// it is not [`DEFAULT_PORT`].
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		if let Some(user) = &self.user {
			write!(f, "{user}@")?;
		}
		match (self.port == DEFAULT_PORT, self.host.contains(':')) {
			(true, _) => f.write_str(&self.host),
			(false, true) => write!(f, "[{}]:{}", self.host, self.port),
			(false, false) => write!(f, "{}:{}", self.host, self.port),
		}
	}
}

/// The hosts file: `hosts` in Tern's config directory.
fn hosts_path() -> Option<PathBuf> {
	crate::settings::config_dir().map(|dir| dir.join("hosts"))
}

/// The hosts the user added, in order (`#` comments and bad lines skipped).
pub fn hosts() -> Vec<HostSpec> {
	hosts_path()
		.map(|path| read_hosts(&path))
		.unwrap_or_default()
}

/// Remembers `spec` (once) at the end of the hosts file.
///
/// # Errors
/// When there is no config directory or the file cannot be written.
pub fn add_host(spec: &HostSpec) -> io::Result<()> {
	let path = hosts_path().ok_or_else(|| io::Error::other("no config directory"))?;
	let mut specs = read_hosts(&path);
	if !specs.contains(spec) {
		specs.push(spec.clone());
	}
	write_hosts(&path, &specs)
}

/// Forgets `spec`.
///
/// # Errors
/// When there is no config directory or the file cannot be written.
pub fn remove_host(spec: &HostSpec) -> io::Result<()> {
	let path = hosts_path().ok_or_else(|| io::Error::other("no config directory"))?;
	let mut specs = read_hosts(&path);
	specs.retain(|s| s != spec);
	write_hosts(&path, &specs)
}

/// The specs in the hosts file at `path`.
fn read_hosts(path: &Path) -> Vec<HostSpec> {
	std::fs::read_to_string(path)
		.unwrap_or_default()
		.lines()
		.map(str::trim)
		.filter(|line| !line.is_empty() && !line.starts_with('#'))
		.filter_map(|line| line.parse().ok())
		.collect()
}

/// Writes `specs` to the hosts file at `path`, one per line, atomically.
fn write_hosts(path: &Path, specs: &[HostSpec]) -> io::Result<()> {
	if let Some(dir) = path.parent() {
		std::fs::create_dir_all(dir)?;
	}
	let mut text =
		String::from("# Remote hosts Tern connects to: [user@]host[:port], one per line.\n");
	for spec in specs {
		text.push_str(&spec.to_string());
		text.push('\n');
	}
	let tmp = path.with_extension("tmp");
	std::fs::write(&tmp, text)?;
	std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A spec.
	fn spec(user: Option<&str>, host: &str, port: u16) -> HostSpec {
		HostSpec { host: host.to_owned(), port, user: user.map(str::to_owned) }
	}

	#[test]
	fn specs_parse_users_hosts_ports_and_ipv6() {
		let cases = [
			("server", spec(None, "server", DEFAULT_PORT)),
			("me@server", spec(Some("me"), "server", DEFAULT_PORT)),
			("me@server:9000", spec(Some("me"), "server", 9000)),
			("a@b@server", spec(Some("a@b"), "server", DEFAULT_PORT)),
			("::1", spec(None, "::1", DEFAULT_PORT)),
			("root@[fd7a:115c::1]:7", spec(Some("root"), "fd7a:115c::1", 7)),
			("[::1]", spec(None, "::1", DEFAULT_PORT)),
		];
		for (text, want) in cases {
			let got: HostSpec = text.parse().unwrap_or_else(|e| panic!("{text}: {e}"));
			assert_eq!(got, want, "{text}");
			assert_eq!(
				got.to_string().parse::<HostSpec>().as_ref(),
				Ok(&got),
				"{text} displays as {got}"
			);
		}
		assert_eq!(spec(None, "::1", 9).authority(), "[::1]:9");
		assert_eq!(spec(None, "::1", 9).to_string(), "[::1]:9");
	}

	#[test]
	fn malformed_specs_say_why() {
		assert_eq!("".parse::<HostSpec>(), Err(ParseError::NoHost));
		assert_eq!("@server".parse::<HostSpec>(), Err(ParseError::EmptyUser));
		assert_eq!("me@:22".parse::<HostSpec>(), Err(ParseError::NoHost));
		assert_eq!("server:0".parse::<HostSpec>(), Err(ParseError::BadPort(String::from("0"))));
		assert_eq!("server:ssh".parse::<HostSpec>(), Err(ParseError::BadPort(String::from("ssh"))));
		assert_eq!("[::1]x".parse::<HostSpec>(), Err(ParseError::BadPort(String::from("x"))));
		assert_eq!("my server".parse::<HostSpec>(), Err(ParseError::BadChar));
	}

	#[test]
	fn the_hosts_file_keeps_order_skips_junk_and_dedups() {
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("hosts");
		std::fs::write(&path, "# mine\nb\n\nnot a host\na@c:9\n").expect("write");
		assert_eq!(read_hosts(&path), vec![spec(None, "b", DEFAULT_PORT), spec(Some("a"), "c", 9)]);
		let mut specs = read_hosts(&path);
		specs.push(spec(None, "d", DEFAULT_PORT));
		write_hosts(&path, &specs).expect("write");
		assert_eq!(read_hosts(&path), specs);
	}
}
