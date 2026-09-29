//! Naming a remote host (`user@host:port`, or `user@<endpoint id>` for a
//! host reached over iroh) and the hosts a user added (`hosts` in Tern's
//! config directory, one per line).
//!
//! An endpoint id is the host key's Ed25519 public key in iroh's text forms:
//! 64 hex digits (what `tern remote serve` prints) or 52 base32 characters.
//! Either parses to the hex form, so one host has one spec. It cannot be a
//! host name: 64 characters are more than a DNS label holds, and a base32
//! form counts only when it decodes to 32 bytes.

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
/// assert!("me@6c3f…(64 hex digits)".parse::<HostSpec>()?.endpoint_id().is_some());
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HostSpec {
	/// Host name or address (IPv6 without brackets), or an endpoint id in
	/// hex ([`HostSpec::endpoint_id`]).
	pub host: String,
	/// UDP port ([`DEFAULT_PORT`] and unused for an endpoint id).
	pub port: u16,
	/// The local user to act as there.
	pub user: Option<String>,
}

impl HostSpec {
	/// `host:port` (`[v6]:port`): what connecting resolves and what
	/// `known_hosts` pins.
	pub fn authority(&self) -> String {
		if self.endpoint_id().is_some() {
			self.host.clone()
		} else if self.host.contains(':') {
			format!("[{}]:{}", self.host, self.port)
		} else {
			format!("{}:{}", self.host, self.port)
		}
	}

	/// The host's iroh endpoint id (its host key) when it is reached over
	/// iroh rather than by name or address.
	pub fn endpoint_id(&self) -> Option<[u8; 32]> {
		endpoint_id(&self.host)
	}

	/// What to call the host before it says its own name: the host name,
	/// or an endpoint id's first ten digits.
	pub fn name(&self) -> String {
		if self.endpoint_id().is_some() {
			format!("{}…", &self.host[..10])
		} else {
			self.host.clone()
		}
	}
}

/// The 32 bytes `text` names as an endpoint id: 64 hex digits (either
/// case).
pub(super) fn endpoint_id(text: &str) -> Option<[u8; 32]> {
	if text.len() != 64 {
		return None;
	}
	let mut out = [0; 32];
	for (byte, &[high, low]) in out.iter_mut().zip(text.as_bytes().as_chunks::<2>().0) {
		let digit = |c: u8| char::from(c).to_digit(16);
		*byte = u8::try_from(digit(high)? << 4 | digit(low)?).ok()?;
	}
	Some(out)
}

/// The 32 bytes a 52-character RFC 4648 base32 endpoint id (either case, no
/// padding, the spare low bits zero) encodes.
fn base32_id(text: &str) -> Option<[u8; 32]> {
	if text.len() != 52 {
		return None;
	}
	let mut out = [0; 32];
	let (mut acc, mut bits, mut at) = (0u32, 0u32, 0);
	for c in text.bytes() {
		let value = match c.to_ascii_uppercase() {
			c @ b'A'..=b'Z' => c - b'A',
			c @ b'2'..=b'7' => c - b'2' + 26,
			_ => return None,
		};
		acc = acc << 5 | u32::from(value);
		bits += 5;
		if bits >= 8 {
			bits -= 8;
			*out.get_mut(at)? = u8::try_from(acc >> bits & 0xff).ok()?;
			at += 1;
			acc &= (1 << bits) - 1;
		}
	}
	(at == 32 && acc == 0).then_some(out)
}

/// `bytes` as 64 lowercase hex digits: an endpoint id's canonical form.
fn hex(bytes: &[u8; 32]) -> String {
	use fmt::Write as _;
	bytes.iter().fold(String::with_capacity(64), |mut out, b| {
		let _ = write!(out, "{b:02x}");
		out
	})
}

/// Whether `bytes` is an Ed25519 public key (a point on the curve), as an
/// endpoint id must be; a browser tab, which has no iroh, takes any.
fn valid_key(bytes: &[u8; 32]) -> bool {
	#[cfg(not(target_arch = "wasm32"))]
	{
		iroh::PublicKey::from_bytes(bytes).is_ok()
	}
	#[cfg(target_arch = "wasm32")]
	{
		let _ = bytes;
		true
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
	/// 64 hex digits that are no Ed25519 public key.
	BadEndpointId,
	/// A port after an endpoint id (iroh finds the host's addresses).
	EndpointIdPort,
}

impl fmt::Display for ParseError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::NoHost => f.write_str("no host name"),
			Self::EmptyUser => f.write_str("no user name before @"),
			Self::BadPort(port) => write!(f, "{port:?} is not a port"),
			Self::BadChar => f.write_str("host names have no spaces or control characters"),
			Self::BadEndpointId => f.write_str("not an endpoint id (no Ed25519 public key)"),
			Self::EndpointIdPort => f.write_str("an endpoint id takes no port"),
		}
	}
}

impl std::error::Error for ParseError {}

impl FromStr for HostSpec {
	type Err = ParseError;

	/// `[user@]host[:port]`, IPv6 hosts in brackets when a port follows
	/// (`[::1]:9000`); the port defaults to [`DEFAULT_PORT`]. Or
	/// `[user@]<endpoint id>`, without a port.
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
		let (id, port) = match rest.rsplit_once(':') {
			Some((id, port)) if !id.contains(':') => (id, Some(port)),
			_ => (rest, None),
		};
		if let Some(bytes) = endpoint_id(id).or_else(|| base32_id(id)) {
			if !valid_key(&bytes) {
				return Err(ParseError::BadEndpointId);
			}
			if port.is_some() {
				return Err(ParseError::EndpointIdPort);
			}
			return Ok(Self { host: hex(&bytes), port: DEFAULT_PORT, user });
		}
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
	let mut text = String::from(
		"# Remote hosts Tern connects to: [user@]host[:port] or [user@]<endpoint id>, one per \
		 line.\n",
	);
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
	fn endpoint_ids_parse_in_either_form_to_one_spec_without_a_port() {
		// The Ed25519 base point: a valid public key.
		let hex = format!("58{}", "66".repeat(31));
		let base32 = "lbtgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztgmzta";
		let want = spec(Some("me"), &hex, DEFAULT_PORT);
		for text in
			[format!("me@{hex}"), format!("me@{}", hex.to_uppercase()), format!("me@{base32}")]
		{
			assert_eq!(text.parse::<HostSpec>(), Ok(want.clone()), "{text}");
		}
		assert_eq!(base32.to_uppercase().parse::<HostSpec>().map(|s| s.host), Ok(hex.clone()));
		assert_eq!(want.to_string(), format!("me@{hex}"), "displays as it parses");
		assert_eq!(want.authority(), hex, "pinned by the id alone");
		assert_eq!(want.name(), "5866666666…");
		assert!(want.endpoint_id().is_some());
		assert_eq!(format!("{hex}:9000").parse::<HostSpec>(), Err(ParseError::EndpointIdPort));
		assert_eq!(
			format!("02{}", "00".repeat(31)).parse::<HostSpec>(),
			Err(ParseError::BadEndpointId)
		);
		// 52 characters that are no base32 id stay a host name.
		let name = "a".repeat(51) + "b";
		assert_eq!(name.parse::<HostSpec>().map(|s| s.endpoint_id()), Ok(None));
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
