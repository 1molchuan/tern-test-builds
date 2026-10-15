//! Tailscale: who a tailnet peer is (`whois`) and which peers there are
//! (`status`), from tailscaled's `LocalAPI`, else from the `tailscale` CLI.
//! The `LocalAPI` is a Unix socket on Linux and with the open-source daemon
//! on macOS; the macOS app serves it on a loopback port behind a token
//! (`macsys_api`, `app_store_api`). Windows keeps it on a pipe only
//! administrators may open: there the CLI answers. A CLI answer may carry
//! warnings ahead of its JSON ([`json`]); one without JSON, or a failure,
//! is reported with what it said.
//!
//! Everything here blocks, for at most [`TIMEOUT`] per call: the `LocalAPI`
//! exchange as a whole and the CLI (killed and reaped when late or when it
//! writes more than [`MAX_RESPONSE`]). The async server calls it on the
//! blocking pool.

#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
#[cfg(unix)]
use std::{io, os::unix::net::UnixStream, path::Path};
use std::{
	net::IpAddr,
	process::Command,
	time::{Duration, Instant},
};

use serde_json::Value;

use crate::bounded::{self, Bounded};

/// Where tailscaled's `LocalAPI` listens (Linux packages, then the
/// open-source daemon on macOS).
#[cfg(unix)]
const SOCKETS: [&str; 3] = [
	"/var/run/tailscale/tailscaled.sock",
	"/run/tailscale/tailscaled.sock",
	"/var/run/tailscaled.socket",
];
/// Where the macOS app from tailscale.com (not the App Store's) says which
/// loopback port its `LocalAPI` is on (`ipnport`, a symbolic link to the
/// number) and the token it wants (`sameuserproof-PORT`, readable by root
/// and admins).
#[cfg(target_os = "macos")]
const MACSYS_DIR: &str = "/Library/Tailscale";
/// What names the App Store app's token among its open files:
/// `…/Group Containers/TEAM.io.tailscale.ipn.macos/sameuserproof-PORT-TOKEN`.
#[cfg(target_os = "macos")]
const APP_STORE_PROOF: &str = ".tailscale.ipn.macos/sameuserproof-";
/// The CLI, in the order tried: on `PATH`, then where installers put it
/// (the macOS app's own binary, Homebrew), since a service's `PATH`
/// (launchd's, systemd's) holds none of those.
#[cfg(unix)]
const CLIS: [&str; 4] = [
	"tailscale",
	"/Applications/Tailscale.app/Contents/MacOS/Tailscale",
	"/opt/homebrew/bin/tailscale",
	"/usr/local/bin/tailscale",
];
/// The CLI, when it is not on `PATH` (the Windows installer's place).
#[cfg(windows)]
const CLIS: [&str; 2] = ["tailscale", r"C:\Program Files\Tailscale\tailscale.exe"];
/// How long one `whois` or `status` may take, `LocalAPI` and CLI together.
pub(super) const TIMEOUT: Duration = Duration::from_secs(3);
/// The largest answer read.
const MAX_RESPONSE: usize = 4 << 20;

/// Whether `ip` is a tailnet address: `100.64.0.0/10` or
/// `fd7a:115c:a1e0::/48` (IPv4-mapped forms included).
pub(super) fn is_tailnet(ip: IpAddr) -> bool {
	match ip.to_canonical() {
		IpAddr::V4(v4) => {
			let [a, b, ..] = v4.octets();
			a == 100 && (b & 0xc0) == 64
		},
		IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
	}
}

/// Whether a connection received on local address `local` came in over
/// Tailscale: it was addressed to this node's tailnet address, and that
/// address sits on the Tailscale interface (`tailscale0` on Linux, a `utun`
/// on macOS). A peer's tailnet source address alone proves nothing: off
/// the tailnet anyone can send from `100.64.0.0/10`. The server's check;
/// like [`whois`], iOS and Windows never run it.
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub(super) fn arrived_on_tailnet(local: Option<IpAddr>) -> bool {
	local.is_some_and(|local| tailnet_ingress(local, &interfaces()))
}

/// [`arrived_on_tailnet`] against the interfaces `ifaces` (name, address).
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
fn tailnet_ingress(local: IpAddr, ifaces: &[(String, IpAddr)]) -> bool {
	let local = local.to_canonical();
	let tailscale_interface = |name: &str| name.starts_with("tailscale") || name.starts_with("utun");
	is_tailnet(local)
		&& ifaces
			.iter()
			.any(|(name, ip)| ip.to_canonical() == local && tailscale_interface(name))
}

/// This host's tailnet IPv4 address (else IPv6) on the Tailscale
/// interface, when it is on a tailnet: what a "Connect from mobile" code
/// offers phones that cannot reach the endpoint id.
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub(super) fn tailnet_ip() -> Option<IpAddr> {
	let ifaces = interfaces();
	let ours = |v4: bool| {
		ifaces
			.iter()
			.map(|(_, ip)| ip.to_canonical())
			.find(|&ip| ip.is_ipv4() == v4 && tailnet_ingress(ip, &ifaces))
	};
	ours(true).or_else(|| ours(false))
}

/// This host's interface addresses.
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
fn interfaces() -> Vec<(String, IpAddr)> {
	let mut list = std::ptr::null_mut();
	// SAFETY: getifaddrs fills `list`, freed below.
	if unsafe { libc::getifaddrs(&raw mut list) } != 0 {
		return Vec::new();
	}
	let mut out = Vec::new();
	let mut cursor = list;
	while !cursor.is_null() {
		// SAFETY: a node of the list getifaddrs returned.
		let ifa = unsafe { &*cursor };
		cursor = ifa.ifa_next;
		if ifa.ifa_addr.is_null() || ifa.ifa_name.is_null() {
			continue;
		}
		// SAFETY: a non-null address whose family says its layout.
		let ip = unsafe {
			match i32::from((*ifa.ifa_addr).sa_family) {
				libc::AF_INET => {
					let sin = &*ifa.ifa_addr.cast::<libc::sockaddr_in>();
					IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)))
				},
				libc::AF_INET6 => {
					let sin6 = &*ifa.ifa_addr.cast::<libc::sockaddr_in6>();
					IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.s6_addr))
				},
				_ => continue,
			}
		};
		// SAFETY: a non-null C string.
		let name = unsafe { std::ffi::CStr::from_ptr(ifa.ifa_name) }
			.to_string_lossy()
			.into_owned();
		out.push((name, ip));
	}
	// SAFETY: the list getifaddrs returned, freed once.
	unsafe { libc::freeifaddrs(list) };
	out
}

/// Who a tailnet peer is.
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Whois {
	/// Its identity for the policy: the owner's login (`user@github`), or
	/// the node's first tag (`tag:ci`) when it is tagged.
	pub principal: String,
	/// The node's name.
	pub node:      String,
}

/// Who the peer at `addr` is.
///
/// # Errors
/// When neither the `LocalAPI` nor the CLI answers ([`ask`]), or the peer
/// is unknown.
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
pub(super) fn whois(addr: SocketAddr) -> Result<Whois, String> {
	let _span = tracing::debug_span!("tailscale_whois", address = %addr).entered();
	let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
	let answer =
		ask(&format!("/localapi/v0/whois?addr={}", addr.to_string().replace(':', "%3A")), &[
			"whois",
			"--json",
			&addr.to_string(),
		])?;
	parse_whois(&answer)
}

/// A `whois` answer as [`Whois`].
#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
fn parse_whois(v: &Value) -> Result<Whois, String> {
	let node = v["Node"]["Name"]
		.as_str()
		.unwrap_or_default()
		.trim_end_matches('.')
		.to_owned();
	let tag = v["Node"]["Tags"]
		.as_array()
		.and_then(|t| t.first())
		.and_then(Value::as_str);
	let login = v["UserProfile"]["LoginName"]
		.as_str()
		.filter(|l| !l.is_empty() && *l != "tagged-devices");
	let principal = tag
		.or(login)
		.ok_or("the peer has no login or tag")?
		.to_owned();
	Ok(Whois { principal, node })
}

/// A tailnet node, from `status`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Node {
	/// Its short host name (`DNSName` up to the first dot).
	pub name:   String,
	/// Its `MagicDNS` name, without the trailing dot.
	pub dns:    String,
	/// Its first tailnet address.
	pub ip:     Option<IpAddr>,
	/// Its OS as Tailscale reports it.
	pub os:     String,
	/// Online now.
	pub online: bool,
	/// Its owner's login.
	pub login:  String,
	/// Its tags.
	pub tags:   Vec<String>,
}

/// The tailnet's other nodes.
///
/// # Errors
/// When neither the `LocalAPI` nor the CLI answers.
pub(super) fn peers() -> Result<Vec<Node>, String> {
	let _span = tracing::debug_span!("tailscale_peers").entered();
	ask("/localapi/v0/status", &["status", "--json"]).map(|v| parse_status(&v))
}

/// A `status` answer's peers.
fn parse_status(v: &Value) -> Vec<Node> {
	let users = &v["User"];
	let Some(peers) = v["Peer"].as_object() else {
		return Vec::new();
	};
	let mut nodes: Vec<Node> = peers
		.values()
		.map(|p| {
			let dns = p["DNSName"]
				.as_str()
				.unwrap_or_default()
				.trim_end_matches('.')
				.to_owned();
			let host = p["HostName"].as_str().unwrap_or_default();
			let name = dns
				.split('.')
				.next()
				.filter(|n| !n.is_empty())
				.unwrap_or(host)
				.to_owned();
			let login = p["UserID"]
				.as_u64()
				.map(|id| &users[id.to_string()]["LoginName"])
				.and_then(Value::as_str)
				.unwrap_or_default();
			Node {
				name,
				dns,
				ip: p["TailscaleIPs"]
					.as_array()
					.and_then(|ips| ips.iter().find_map(|ip| ip.as_str()?.parse().ok())),
				os: p["OS"].as_str().unwrap_or_default().to_owned(),
				online: p["Online"].as_bool().unwrap_or(false),
				login: login.to_owned(),
				tags: p["Tags"].as_array().map_or_default(|t| {
					t.iter()
						.filter_map(|t| Some(t.as_str()?.to_owned()))
						.collect()
				}),
			}
		})
		.collect();
	nodes.sort_by(|a, b| a.name.cmp(&b.name));
	nodes
}

/// The JSON answer to `GET api` from the `LocalAPI`, else to the CLI run
/// with `args`, within [`TIMEOUT`].
///
/// # Errors
/// What each `LocalAPI` and CLI found said, in order (`tailscale is not
/// installed` when none is found).
fn ask(api: &str, args: &[&str]) -> Result<Value, String> {
	let deadline = Instant::now() + TIMEOUT;
	let mut tried = Vec::new();
	#[cfg(unix)]
	if let Some(found) = local_api(api, deadline, &mut tried) {
		return Ok(found);
	}
	#[cfg(windows)]
	let _ = api;
	if let Some(found) = cli(&CLIS, args, deadline, &mut tried) {
		return Ok(found);
	}
	if tried.is_empty() {
		return Err(String::from("tailscale is not installed (no LocalAPI, no CLI)"));
	}
	Err(tried.join("; "))
}

/// The JSON object in a `LocalAPI` or CLI answer `out`, from the first line
/// that starts one: a CLI may warn ahead of it.
///
/// # Errors
/// When there is none, or it is malformed, quoting the start of `out`.
fn json(out: &[u8]) -> Result<Value, String> {
	let starts = std::iter::once(0).chain(
		out.iter()
			.enumerate()
			.filter(|&(_, &b)| b == b'\n')
			.map(|(at, _)| at + 1),
	);
	for start in starts {
		let line = &out[start..];
		let indent = line
			.iter()
			.take_while(|b| matches!(b, b' ' | b'\t' | b'\r'))
			.count();
		if line.get(indent) != Some(&b'{') {
			continue;
		}
		// Only the first object: whatever follows it is not ours to read.
		return match serde_json::Deserializer::from_slice(&line[indent..])
			.into_iter::<Value>()
			.next()
		{
			Some(Ok(value)) => Ok(value),
			Some(Err(error)) => Err(format!("malformed JSON ({error}): {}", bounded::head(out))),
			None => Err(format!("no JSON in the answer: {}", bounded::head(out))),
		};
	}
	Err(format!("no JSON in the answer: {}", bounded::head(out)))
}

/// The time left until `deadline`; an error once it passed.
#[cfg(unix)]
fn remaining(deadline: Instant) -> Result<Duration, String> {
	deadline
		.checked_duration_since(Instant::now())
		.filter(|d| !d.is_zero())
		.ok_or_else(|| String::from("tailscale timed out"))
}

/// The JSON answer to `GET path` from the first `LocalAPI` found that gives
/// one by `deadline`: tailscaled's socket, else (macOS) the app's loopback
/// port (`macsys_api`, `app_store_api`). What each one found said goes to
/// `tried`.
#[cfg(unix)]
fn local_api(path: &str, deadline: Instant, tried: &mut Vec<String>) -> Option<Value> {
	let mut answered = |at: String, answer: Result<Vec<u8>, String>| {
		answer
			.and_then(|body| json(&body))
			.map_err(|why| tried.push(format!("LocalAPI {at}: {why}")))
			.ok()
	};
	if let Some(socket) = SOCKETS.iter().map(Path::new).find(|p| p.exists()) {
		let answer = UnixStream::connect(socket)
			.map_err(|e| e.to_string())
			.and_then(|stream| get(stream, path, None, deadline));
		if let Some(found) = answered(socket.display().to_string(), answer) {
			return Some(found);
		}
	}
	#[cfg(target_os = "macos")]
	for find in [macsys_api as fn(Instant) -> Option<(u16, String)>, app_store_api] {
		let Some((port, token)) = find(deadline) else {
			continue;
		};
		let at = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
		let answer = remaining(deadline)
			.and_then(|left| {
				std::net::TcpStream::connect_timeout(&at, left).map_err(|e| e.to_string())
			})
			.and_then(|stream| get(stream, path, Some(&token), deadline));
		if let Some(found) = answered(at.to_string(), answer) {
			return Some(found);
		}
	}
	None
}

/// The port and token of the `LocalAPI` of the macOS app from
/// tailscale.com, from [`MACSYS_DIR`] (when this process may read it: as
/// root or an admin).
#[cfg(target_os = "macos")]
fn macsys_api(_deadline: Instant) -> Option<(u16, String)> {
	let dir = Path::new(MACSYS_DIR);
	let port = std::fs::read_link(dir.join("ipnport")).ok()?;
	let port = port.to_str()?;
	let token = std::fs::read_to_string(dir.join(format!("sameuserproof-{port}"))).ok()?;
	let token = token.trim();
	(!token.is_empty()).then(|| Some((port.parse().ok()?, token.to_owned())))?
}

/// The port and token of the `LocalAPI` of the App Store's macOS app: in
/// the name of a file its network extension keeps open, which `lsof` sees
/// (any user's, as root).
#[cfg(target_os = "macos")]
fn app_store_api(deadline: Instant) -> Option<(u16, String)> {
	let mut lsof = Command::new("/usr/sbin/lsof");
	lsof.args(["-n", "-a", "-c", "IPNExtension", "-F", "n"]);
	let out = bounded::output(lsof, None, deadline, MAX_RESPONSE).ok()?;
	app_store_proof(&String::from_utf8_lossy(&out))
}

/// The port and token in `lsof -F n` output `lsof` that names the App
/// Store app's token file ([`APP_STORE_PROOF`]).
#[cfg(target_os = "macos")]
fn app_store_proof(lsof: &str) -> Option<(u16, String)> {
	lsof.lines().find_map(|line| {
		let at = line.find(APP_STORE_PROOF)?;
		let (port, token) = line[at + APP_STORE_PROOF.len()..].split_once('-')?;
		let token = token.trim();
		(!token.is_empty()).then(|| Some((port.parse().ok()?, token.to_owned())))?
	})
}

/// A `LocalAPI` connection whose reads and writes can be bounded.
#[cfg(unix)]
trait Timed: io::Read + io::Write {
	/// Gives each read and write at most `left`.
	fn limit(&self, left: Duration) -> io::Result<()>;
}

#[cfg(unix)]
impl Timed for UnixStream {
	fn limit(&self, left: Duration) -> io::Result<()> {
		self.set_read_timeout(Some(left))?;
		self.set_write_timeout(Some(left))
	}
}

#[cfg(target_os = "macos")]
impl Timed for std::net::TcpStream {
	fn limit(&self, left: Duration) -> io::Result<()> {
		self.set_read_timeout(Some(left))?;
		self.set_write_timeout(Some(left))
	}
}

/// `GET path` over the `LocalAPI` connection `stream`, with `token` as the
/// password when the `LocalAPI` wants one, done by `deadline`.
///
/// # Errors
/// When the exchange fails or the answer is not `200` (quoting its start).
#[cfg(unix)]
fn get(
	mut stream: impl Timed,
	path: &str,
	token: Option<&str>,
	deadline: Instant,
) -> Result<Vec<u8>, String> {
	use stencil_encoding::base64::{Engine as _, STANDARD};
	stream
		.limit(remaining(deadline)?)
		.map_err(|e| e.to_string())?;
	let auth = token.map_or_else(String::new, |token| {
		let basic = STANDARD.encode(format!(":{token}"));
		format!("Authorization: Basic {basic}\r\n")
	});
	// tailscaled checks the Host header against its socket name.
	write!(
		stream,
		"GET {path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\n{auth}Connection: close\r\n\r\n"
	)
	.map_err(|e| e.to_string())?;
	let mut response = Vec::new();
	let mut buf = [0; 16 << 10];
	loop {
		// macOS refuses new socket timeouts (EINVAL) once the peer has
		// closed, as tailscaled does after its answer; the read then returns
		// what is buffered and the end without waiting, so the last limit
		// set still bounds it.
		let left = remaining(deadline)?;
		if let Err(error) = stream.limit(left)
			&& error.kind() != io::ErrorKind::InvalidInput
		{
			return Err(error.to_string());
		}
		let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
		if n == 0 {
			break;
		}
		if response.len() + n > MAX_RESPONSE {
			return Err(String::from("answer too large"));
		}
		response.extend_from_slice(&buf[..n]);
	}
	let split = response
		.windows(4)
		.position(|w| w == b"\r\n\r\n")
		.ok_or_else(|| format!("malformed answer: {}", bounded::head(&response)))?;
	let body = &response[split + 4..];
	let status = response.split(|&b| b == b'\n').next().unwrap_or_default();
	let status = String::from_utf8_lossy(status);
	if status.split_whitespace().nth(1) != Some("200") {
		return Err(format!("{}: {}", status.trim(), bounded::head(body)));
	}
	Ok(body.to_vec())
}

/// The JSON answer of the first CLI of `clis` (in order: names on `PATH`
/// or paths) that is found and gives one to `args` by `deadline`. What each
/// one found said goes to `tried`.
fn cli(clis: &[&str], args: &[&str], deadline: Instant, tried: &mut Vec<String>) -> Option<Value> {
	for &exe in clis {
		let why = match bounded::output(cli_command(exe, args), None, deadline, MAX_RESPONSE) {
			Err(Bounded::NotFound) => continue,
			Ok(out) => match json(&out) {
				Ok(found) => return Some(found),
				Err(why) => why,
			},
			Err(Bounded::Failed(why)) => why,
		};
		tried.push(format!("{exe} {}: {why}", args.join(" ")));
	}
	None
}

/// The command running the CLI `exe` with `args`. With `TERM` set: the
/// macOS app's binary acts as the CLI only when it looks run from a
/// terminal, and otherwise tries to start the app, saying so on its
/// standard output and exiting 0 (a service has no `TERM`).
fn cli_command(exe: &str, args: &[&str]) -> Command {
	let mut command = Command::new(exe);
	stencil_platform::console::windowless(&mut command)
		.args(args)
		.env("TERM", "dumb");
	command
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A hang guard: [`TIMEOUT`]'s 3 s would trip on a loaded run.
	#[cfg(unix)]
	const PATIENCE: Duration = Duration::from_secs(10);

	#[test]
	fn tailnet_addresses_are_recognized() {
		for ip in ["100.64.0.1", "100.127.255.254", "fd7a:115c:a1e0::1", "::ffff:100.100.1.1"] {
			assert!(is_tailnet(ip.parse().expect("ip")), "{ip}");
		}
		for ip in ["100.63.255.255", "100.128.0.0", "10.0.0.1", "fd7a:115c:a1e1::1", "::1"] {
			assert!(!is_tailnet(ip.parse().expect("ip")), "{ip}");
		}
	}

	#[test]
	#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
	fn tailscale_ingress_needs_the_tailnet_address_on_the_tailscale_interface() {
		let ip = |s: &str| s.parse::<IpAddr>().expect("ip");
		let ifaces = [
			(String::from("eth0"), ip("100.64.0.9")),
			(String::from("tailscale0"), ip("100.64.0.5")),
			(String::from("utun4"), ip("fd7a:115c:a1e0::5")),
			(String::from("lo"), ip("127.0.0.1")),
		];
		assert!(tailnet_ingress(ip("100.64.0.5"), &ifaces));
		assert!(
			tailnet_ingress(ip("::ffff:100.64.0.5"), &ifaces),
			"dual-stack sockets see mapped addresses"
		);
		assert!(tailnet_ingress(ip("fd7a:115c:a1e0::5"), &ifaces));
		assert!(!tailnet_ingress(ip("100.64.0.9"), &ifaces), "a CGNAT address on another interface");
		assert!(!tailnet_ingress(ip("127.0.0.1"), &ifaces), "loopback");
		assert!(!tailnet_ingress(ip("100.64.0.7"), &ifaces), "no interface has it");
		assert!(!arrived_on_tailnet(None), "an unknown local address never counts");
		assert!(!arrived_on_tailnet(Some(ip("127.0.0.1"))));
	}

	#[test]
	#[cfg(all(unix, not(any(target_os = "ios", target_os = "android"))))]
	fn whois_names_logins_and_tagged_nodes() {
		let parse_whois = |out: &[u8]| json(out).and_then(|v| super::parse_whois(&v));
		let user = br#"{"Node":{"Name":"laptop.tail1.ts.net.","Tags":null},"UserProfile":{"LoginName":"alice@github"}}"#;
		assert_eq!(
			parse_whois(user),
			Ok(Whois {
				principal: "alice@github".into(),
				node:      "laptop.tail1.ts.net".into(),
			})
		);
		let tagged = br#"{"Node":{"Name":"ci.tail1.ts.net.","Tags":["tag:ci","tag:x"]},"UserProfile":{"LoginName":"tagged-devices"}}"#;
		assert_eq!(parse_whois(tagged).expect("tagged").principal, "tag:ci");
		assert!(parse_whois(br#"{"Node":{},"UserProfile":{"LoginName":"tagged-devices"}}"#).is_err());
		let warned = b"Warning: client version \"1.80.0\" != tailscaled server version \"1.82.5\"\n{\n  \"Node\": {\"Name\": \"pc.tail1.ts.net.\"},\n  \"UserProfile\": {\"LoginName\": \"me@github\"}\n}\n";
		assert_eq!(
			parse_whois(warned).expect("JSON after a warning").principal,
			"me@github",
			"warnings ahead of the JSON do not matter"
		);
	}

	#[test]
	fn answers_without_json_say_what_they_were() {
		assert_eq!(
			json(b"  {\"a\": 1}\ntrailing words\n"),
			Ok(serde_json::json!({"a": 1})),
			"indented, followed by more"
		);
		// The macOS app's binary run without a terminal (Tern's service).
		let gui = "The Tailscale GUI failed to start: The operation couldn’t be completed. \
		           (Tailscale.CLIError error 3.)\n";
		let error = json(gui.as_bytes()).expect_err("no JSON");
		assert!(
			error.starts_with("no JSON in the answer: \"The Tailscale GUI failed to start"),
			"{error}"
		);
		assert_eq!(json(b""), Err(String::from("no JSON in the answer: \"\"")));
		let cut = json(b"{\"Node\": {\"Name\"").expect_err("truncated");
		assert!(cut.starts_with("malformed JSON ("), "{cut}");
		assert!(cut.ends_with(r#": "{\"Node\": {\"Name\"""#), "{cut}");
	}

	#[test]
	#[cfg(unix)]
	fn the_cli_is_looked_for_on_path_first_and_run_as_a_cli() {
		use std::os::unix::fs::PermissionsExt as _;
		// PATH first, then the macOS app's binary, then Homebrew's.
		assert_eq!(CLIS[0], "tailscale");
		let app = CLIS
			.iter()
			.position(|c| c.starts_with("/Applications/Tailscale.app/"));
		let brew = CLIS.iter().position(|c| c.starts_with("/opt/homebrew/"));
		assert!(app.is_some_and(|app| brew.is_some_and(|brew| app < brew)), "{CLIS:?}");

		let dir = tempfile::tempdir().expect("tmp");
		let script = |name: &str, body: &str| {
			let path = dir.path().join(name);
			std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
			std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
			path.display().to_string()
		};
		let missing = dir.path().join("missing").display().to_string();
		let broken =
			script("broken", "echo 'failed to connect to local Tailscale daemon' >&2; exit 1");
		// As the macOS app's binary: the CLI only with TERM set.
		let app = script(
			"app",
			"[ -n \"$TERM\" ] || { echo 'The Tailscale GUI failed to start'; exit 0; }\nprintf \
			 '{\"args\":\"%s\"}\\n' \"$*\"",
		);
		let later = script("later", "echo '{\"later\":true}'");
		let deadline = Instant::now() + PATIENCE;

		let mut tried = Vec::new();
		let found =
			cli(&[&*missing, &*broken, &*app, &*later], &["whois", "--json"], deadline, &mut tried);
		assert_eq!(found, Some(serde_json::json!({"args": "whois --json"})));
		// What it said to standard error comes within a 200 ms grace a loaded
		// run can miss, so only the failure is checked.
		let failed = format!("{broken} whois --json: exit status: 1");
		assert!(
			tried.len() == 1 && tried[0].starts_with(&failed),
			"a missing CLI is skipped; a failing one is reported: {tried:?}"
		);

		let noise = script("noise", "echo 'usage: tailscale whois'");
		let mut tried = Vec::new();
		let found = cli(&[&*noise, &*later], &["whois"], deadline, &mut tried);
		assert_eq!(
			found,
			Some(serde_json::json!({"later": true})),
			"one without JSON is passed over"
		);
		assert_eq!(tried, [format!(
			"{noise} whois: no JSON in the answer: \"usage: tailscale whois\""
		)]);

		let mut tried = Vec::new();
		assert_eq!(cli(&[&*missing], &["status"], deadline, &mut tried), None);
		assert!(tried.is_empty(), "nothing found, nothing tried");
		let command = cli_command("tailscale", &[]);
		assert!(
			command
				.get_envs()
				.any(|(k, v)| k == "TERM" && v.is_some_and(|v| v == "dumb")),
			"TERM is set even for a service without one"
		);
	}

	#[test]
	#[cfg(unix)]
	fn the_local_api_gets_the_token_and_failures_quote_the_answer() {
		use std::io::{Read as _, Write as _};
		let serve = |answer: &'static str| {
			let (client, mut server) = UnixStream::pair().expect("pair");
			let request = std::thread::spawn(move || {
				let mut request = Vec::new();
				let mut buf = [0; 1024];
				while !request.ends_with(b"\r\n\r\n") {
					let n = server.read(&mut buf).expect("read");
					assert_ne!(n, 0, "the request ends");
					request.extend_from_slice(&buf[..n]);
				}
				server.write_all(answer.as_bytes()).expect("write");
				String::from_utf8(request).expect("utf-8")
			});
			(client, request)
		};
		let deadline = Instant::now() + PATIENCE;
		let (client, request) = serve("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{}");
		assert_eq!(get(client, "/localapi/v0/status", Some("secret"), deadline), Ok(b"{}".to_vec()));
		let request = request.join().expect("served");
		assert!(request.starts_with("GET /localapi/v0/status HTTP/1.0\r\n"), "{request}");
		assert!(request.contains("\r\nHost: local-tailscaled.sock\r\n"), "{request}");
		// The password `secret` with no user name.
		assert!(request.contains("\r\nAuthorization: Basic OnNlY3JldA==\r\n"), "{request}");

		let (client, request) = serve("HTTP/1.1 404 Not Found\r\n\r\nno match for IP:port\n");
		assert_eq!(
			get(client, "/localapi/v0/whois?addr=x", None, deadline),
			Err(String::from("HTTP/1.1 404 Not Found: \"no match for IP:port\""))
		);
		assert!(!request.join().expect("served").contains("Authorization"), "no token, no password");
	}

	#[test]
	#[cfg(target_os = "macos")]
	fn the_app_store_apps_token_is_read_from_its_open_files() {
		let lsof = "p812\nfcwd\nn/\nftxt\nn/Users/me/Library/Group \
		            Containers/W5364U7YZB.io.tailscale.ipn.macos/\
		            sameuserproof-61577-2ae2ec9e0aa2005784f1\n";
		assert_eq!(app_store_proof(lsof), Some((61577, String::from("2ae2ec9e0aa2005784f1"))));
		assert_eq!(app_store_proof("p812\nn/\n"), None);
		assert_eq!(app_store_proof("n/x.io.tailscale.ipn.macos/sameuserproof-61577-\n"), None);
	}

	#[test]
	fn status_lists_peers_with_their_owners() {
		let json = br#"{
			"Peer": {
				"nodekey:b": {"DNSName":"server.tail1.ts.net.","HostName":"Server","TailscaleIPs":["100.64.0.2","fd7a:115c:a1e0::2"],"OS":"linux","Online":true,"UserID":7,"Tags":["tag:tern"]},
				"nodekey:a": {"DNSName":"","HostName":"phone","TailscaleIPs":[],"OS":"iOS","Online":false,"UserID":7}
			},
			"User": {"7": {"LoginName":"me@github"}}
		}"#;
		let nodes = parse_status(&super::json(json).expect("parses"));
		assert_eq!(nodes.len(), 2);
		assert_eq!((nodes[0].name.as_str(), nodes[0].ip, nodes[0].online), ("phone", None, false));
		let server = &nodes[1];
		assert_eq!(
			(server.name.as_str(), server.dns.as_str(), server.login.as_str()),
			("server", "server.tail1.ts.net", "me@github")
		);
		assert_eq!(server.ip, Some("100.64.0.2".parse().expect("ip")));
		assert_eq!(server.tags, vec![String::from("tag:tern")]);
	}
}
