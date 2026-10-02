//! Tailscale: who a tailnet peer is (`whois`) and which peers there are
//! (`status`), from tailscaled's `LocalAPI` on its Unix socket, else from
//! the `tailscale` CLI (the macOS app keeps its `LocalAPI` elsewhere, and
//! Windows keeps it on a pipe only administrators may open: there the CLI
//! answers).
//!
//! Everything here blocks, for at most [`TIMEOUT`] per call: the `LocalAPI`
//! exchange as a whole and the CLI (killed and reaped when late or when it
//! writes more than [`MAX_RESPONSE`]). The async server calls it on the
//! blocking pool.

#[cfg(all(unix, not(target_os = "ios")))]
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::{
	io::Read as _,
	net::IpAddr,
	process::{Command, Stdio},
	time::{Duration, Instant},
};
#[cfg(unix)]
use std::{io::Write as _, os::unix::net::UnixStream, path::Path};

use serde_json::Value;

/// Where tailscaled's `LocalAPI` listens (Linux packages, then the
/// open-source daemon on macOS).
#[cfg(unix)]
const SOCKETS: [&str; 3] = [
	"/var/run/tailscale/tailscaled.sock",
	"/run/tailscale/tailscaled.sock",
	"/var/run/tailscaled.socket",
];
/// The CLI, when it is not on `PATH` (the macOS app, Homebrew).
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
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) fn arrived_on_tailnet(local: Option<IpAddr>) -> bool {
	local.is_some_and(|local| tailnet_ingress(local, &interfaces()))
}

/// [`arrived_on_tailnet`] against the interfaces `ifaces` (name, address).
#[cfg(all(unix, not(target_os = "ios")))]
fn tailnet_ingress(local: IpAddr, ifaces: &[(String, IpAddr)]) -> bool {
	let local = local.to_canonical();
	let tailscale_interface = |name: &str| name.starts_with("tailscale") || name.starts_with("utun");
	is_tailnet(local)
		&& ifaces
			.iter()
			.any(|(name, ip)| ip.to_canonical() == local && tailscale_interface(name))
}

/// This host's interface addresses.
#[cfg(all(unix, not(target_os = "ios")))]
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
#[cfg(all(unix, not(target_os = "ios")))]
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
/// When neither the `LocalAPI` nor the CLI answers, or the peer is unknown.
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) fn whois(addr: SocketAddr) -> Result<Whois, String> {
	let _span = tracing::debug_span!("tailscale_whois", address = %addr).entered();
	let deadline = Instant::now() + TIMEOUT;
	let addr = SocketAddr::new(addr.ip().to_canonical(), addr.port());
	let json = local_api(
		&format!("/localapi/v0/whois?addr={}", addr.to_string().replace(':', "%3A")),
		deadline,
	)
	.or_else(|_| cli(&["whois", "--json", &addr.to_string()], deadline))?;
	parse_whois(&json)
}

/// A `whois` answer as [`Whois`].
#[cfg(all(unix, not(target_os = "ios")))]
fn parse_whois(json: &[u8]) -> Result<Whois, String> {
	let v: Value = serde_json::from_slice(json).map_err(|e| format!("tailscale whois: {e}"))?;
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
		.ok_or("tailscale whois: the peer has no login or tag")?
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
	let deadline = Instant::now() + TIMEOUT;
	#[cfg(unix)]
	let json = local_api("/localapi/v0/status", deadline)
		.or_else(|_| cli(&["status", "--json"], deadline))?;
	#[cfg(windows)]
	let json = cli(&["status", "--json"], deadline)?;
	parse_status(&json)
}

/// A `status` answer's peers.
fn parse_status(json: &[u8]) -> Result<Vec<Node>, String> {
	let v: Value = serde_json::from_slice(json).map_err(|e| format!("tailscale status: {e}"))?;
	let users = &v["User"];
	let Some(peers) = v["Peer"].as_object() else {
		return Ok(Vec::new());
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
				tags: p["Tags"]
					.as_array()
					.map(|t| {
						t.iter()
							.filter_map(|t| Some(t.as_str()?.to_owned()))
							.collect()
					})
					.unwrap_or_default(),
			}
		})
		.collect();
	nodes.sort_by(|a, b| a.name.cmp(&b.name));
	Ok(nodes)
}

/// The time left until `deadline`; an error once it passed.
fn remaining(deadline: Instant) -> Result<Duration, String> {
	deadline
		.checked_duration_since(Instant::now())
		.filter(|d| !d.is_zero())
		.ok_or_else(|| String::from("tailscale timed out"))
}

/// `GET path` from tailscaled's `LocalAPI` socket, done by `deadline`.
#[cfg(unix)]
fn local_api(path: &str, deadline: Instant) -> Result<Vec<u8>, String> {
	let socket = SOCKETS
		.iter()
		.map(Path::new)
		.find(|p| p.exists())
		.ok_or("no tailscaled socket")?;
	let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
	stream
		.set_write_timeout(Some(remaining(deadline)?))
		.map_err(|e| e.to_string())?;
	// tailscaled checks the Host header against its socket name.
	write!(
		stream,
		"GET {path} HTTP/1.0\r\nHost: local-tailscaled.sock\r\nConnection: close\r\n\r\n"
	)
	.map_err(|e| e.to_string())?;
	let mut response = Vec::new();
	let mut buf = [0; 16 << 10];
	loop {
		stream
			.set_read_timeout(Some(remaining(deadline)?))
			.map_err(|e| e.to_string())?;
		let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
		if n == 0 {
			break;
		}
		if response.len() + n > MAX_RESPONSE {
			return Err(String::from("LocalAPI: answer too large"));
		}
		response.extend_from_slice(&buf[..n]);
	}
	let split = response
		.windows(4)
		.position(|w| w == b"\r\n\r\n")
		.ok_or("malformed LocalAPI response")?;
	let status = response.split(|&b| b == b'\n').next().unwrap_or_default();
	if String::from_utf8_lossy(status).split_whitespace().nth(1) != Some("200") {
		return Err(format!("LocalAPI: {}", String::from_utf8_lossy(status).trim()));
	}
	Ok(response[split + 4..].to_vec())
}

/// The output of `tailscale ARGS…`, by `deadline`.
fn cli(args: &[&str], deadline: Instant) -> Result<Vec<u8>, String> {
	for exe in CLIS {
		let mut command = Command::new(exe);
		stencil_platform::console::windowless(&mut command).args(args);
		match bounded(command, deadline) {
			Err(Bounded::NotFound) => {},
			Ok(out) => return Ok(out),
			Err(Bounded::Failed(why)) => return Err(format!("tailscale {}: {why}", args.join(" "))),
		}
	}
	Err(String::from("tailscale is not installed"))
}

/// Why [`bounded`] has no output.
#[derive(Debug, PartialEq, Eq)]
enum Bounded {
	/// The program does not exist.
	NotFound,
	/// It failed, ran late or wrote too much.
	Failed(String),
}

/// The standard output of `command` if it exits successfully by
/// `deadline` having written at most [`MAX_RESPONSE`] bytes; otherwise it
/// is killed. Either way it is reaped before this returns.
fn bounded(mut command: Command, deadline: Instant) -> Result<Vec<u8>, Bounded> {
	let failed = |why: &str| Bounded::Failed(why.to_owned());
	let mut child = match command
		.stdin(Stdio::null())
		.stdout(Stdio::piped())
		.stderr(Stdio::null())
		.spawn()
	{
		Ok(child) => child,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(Bounded::NotFound),
		Err(error) => return Err(Bounded::Failed(error.to_string())),
	};
	let Some(mut stdout) = child.stdout.take() else {
		let _ = child.kill();
		let _ = child.wait();
		return Err(failed("no output pipe"));
	};
	let (tx, rx) = kanal::unbounded();
	// The reader ends at end of output: at exit, or when the child is
	// killed below.
	let reader = std::thread::Builder::new()
		.name("tern-tailscale-cli".into())
		.spawn(move || {
			let mut out = Vec::new();
			let limit = u64::try_from(MAX_RESPONSE).unwrap_or(u64::MAX) + 1;
			let result = std::io::Read::take(&mut stdout, limit)
				.read_to_end(&mut out)
				.map(|_| out);
			let _ = tx.send(result);
		});
	let output = match reader {
		Err(error) => Err(Bounded::Failed(error.to_string())),
		Ok(_) => match remaining(deadline).map(|left| rx.recv_timeout(left)) {
			Ok(Ok(Ok(out))) if out.len() <= MAX_RESPONSE => Ok(out),
			Ok(Ok(Ok(_))) => Err(failed("too much output")),
			Ok(Ok(Err(error))) => Err(Bounded::Failed(error.to_string())),
			Ok(Err(_)) | Err(_) => Err(failed("timed out")),
		},
	};
	if output.is_err() {
		let _ = child.kill();
		let _ = child.wait();
		return output;
	}
	loop {
		match child.try_wait() {
			Ok(Some(status)) if status.success() => return output,
			Ok(Some(status)) => return Err(Bounded::Failed(status.to_string())),
			Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
			Ok(None) | Err(_) => {
				let _ = child.kill();
				let _ = child.wait();
				return Err(failed("timed out"));
			},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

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
	#[cfg(all(unix, not(target_os = "ios")))]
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
	#[cfg(unix)]
	fn helper_programs_are_killed_when_late_or_flooding() {
		let sh = |script: &str| {
			let mut command = Command::new("/bin/sh");
			command.args(["-c", script]);
			command
		};
		let start = Instant::now();
		assert_eq!(bounded(sh("echo hi"), start + TIMEOUT), Ok(b"hi\n".to_vec()));
		assert!(matches!(bounded(sh("exit 3"), start + TIMEOUT), Err(Bounded::Failed(_))));
		assert_eq!(
			bounded(Command::new("/no/such/tailscale"), start + TIMEOUT),
			Err(Bounded::NotFound)
		);
		// One that never exits: late, killed and reaped.
		let pid_file = tempfile::NamedTempFile::new().expect("tmp");
		let script = format!("echo $$ > {}; exec sleep 60", pid_file.path().display());
		let begun = Instant::now();
		let late = bounded(sh(&script), begun + Duration::from_millis(300));
		assert_eq!(late, Err(Bounded::Failed(String::from("timed out"))));
		assert!(
			begun.elapsed() < Duration::from_secs(3),
			"the deadline holds: {:?}",
			begun.elapsed()
		);
		let pid: libc::pid_t = std::fs::read_to_string(pid_file.path())
			.expect("pid")
			.trim()
			.parse()
			.expect("a pid");
		// SAFETY: kill with signal 0 only checks the process exists.
		let alive = unsafe { libc::kill(pid, 0) } == 0;
		assert!(!alive, "the child is gone (killed and reaped)");
		// One that floods its output: stopped at the cap, well before the
		// deadline.
		let begun = Instant::now();
		assert_eq!(
			bounded(Command::new("yes"), begun + Duration::from_secs(20)),
			Err(Bounded::Failed(String::from("too much output")))
		);
		assert!(begun.elapsed() < Duration::from_secs(10));
	}

	#[test]
	#[cfg(all(unix, not(target_os = "ios")))]
	fn whois_names_logins_and_tagged_nodes() {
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
		let nodes = parse_status(json).expect("parses");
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
