//! `tern remote serve`: the network service (see the [module docs](super)
//! for the design and threat model).
//!
//! Two endpoints take connections: the direct one on UDP [`DEFAULT_PORT`]
//! and, unless `--no-iroh`, an iroh endpoint with the host key as its
//! identity ([`overlay`]). Both feed one pipeline: rate limit → QUIC/TLS
//! handshake → authentication on the control stream ([`authenticate`]) →
//! the user's session daemon ([`attach`]: in system mode through a real
//! login) → [`proxy`] until either side leaves. Everything before
//! authentication succeeds — handshake, control stream, authentication,
//! the denial — runs under one absolute deadline ([`PRE_AUTH`]).
//!
//! On `SIGTERM` or `SIGINT` the service closes every connection saying
//! `restarting` and gives the closes a moment to go out ([`stop`]), so
//! clients reconnect at once instead of waiting out their idle timeout.

use std::{
	collections::{HashMap, HashSet},
	ffi::CStr,
	fmt,
	fs::File,
	io::{self, Read as _},
	net::{IpAddr, SocketAddr},
	os::{
		fd::FromRawFd as _,
		unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
	},
	path::{Path, PathBuf},
	process::{Child, ExitCode, Stdio},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use bytes::Bytes;
use noq::{Endpoint, RecvStream, SendStream};
use parking_lot::Mutex;
use ssh_key::PublicKey;
use tokio::{
	net::{
		UnixStream,
		unix::{OwnedReadHalf, OwnedWriteHalf},
	},
	sync::{Semaphore, mpsc},
};

use super::{
	DEFAULT_PORT, auth,
	conn::Conn,
	limit::{Limiter, Source},
	login,
	overlay::{self, Infra},
	policy::{self, Pam, Policy},
	proto::{self, ClientMsg, ServerMsg},
	tailscale, tls,
};
use crate::{
	daemon::{
		identity::{self, Hop, Identity, Method, sanitize},
		wire::{self, Reply, Request, Route},
	},
	login_env::Account,
};

/// How long authentication may take.
const HANDSHAKE: Duration = Duration::from_secs(10);
/// How long a connection may take from its first packet until it is
/// authenticated or has heard "denied": [`HANDSHAKE`], [`DENY_DELAY`] and
/// room for the TLS handshake and the denial. A connection past it is
/// closed, whatever it is waiting for, and its handshake slot freed.
const PRE_AUTH: Duration = Duration::from_secs(15);
/// Tailscale `whois` lookups in progress at once (each on a blocking
/// thread, for at most [`tailscale::TIMEOUT`]); beyond them clients fall
/// back to SSH keys.
const MAX_WHOIS: usize = 4;
/// The largest `authorized_keys` read.
const MAX_AUTHORIZED_KEYS: u64 = 1 << 20;
/// How long a failed attempt waits before it hears "denied".
const DENY_DELAY: Duration = Duration::from_secs(1);
/// How long a silent connection lives (clients keep alive every 2 s).
const IDLE: Duration = Duration::from_secs(30);
/// Handshakes in progress at once.
const MAX_PENDING: usize = 64;
/// Keys a client may offer.
const MAX_KEYS: usize = 16;
/// How long a freshly started daemon (user mode) gets to answer.
const STARTUP: Duration = Duration::from_secs(5);
/// The close code telling clients the service is stopping and will be back:
/// reconnect now.
const RESTARTING: u32 = 3;
/// How long a stopping service waits for its closes to go out.
const STOP_GRACE: Duration = Duration::from_secs(1);

/// Whom the service serves.
enum Mode {
	/// `--user`: only the invoking user, no login switching; refused at
	/// startup while their Remote hosts setting is off
	/// ([`crate::settings::Settings::remote_hosts`]).
	User {
		/// The user.
		account:    Account,
		/// Who may act as them.
		policy:     Policy,
		/// Their `authorized_keys`.
		authorized: PathBuf,
	},
	/// Root: any user the policy (re-read per connection) allows, through a
	/// real login.
	System {
		/// The policy file.
		access: PathBuf,
	},
}

/// The service's state.
struct Server {
	/// Whom it serves.
	mode:    Mode,
	/// This host's name, for identity hops.
	host:    String,
	/// Failed attempts by address.
	limiter: Mutex<Limiter>,
	/// Bounds handshakes in progress.
	pending: Semaphore,
	/// Bounds Tailscale lookups in progress (a permit lives as long as its
	/// blocking worker, even when the handshake gave up on it).
	whois:   Arc<Semaphore>,
	/// [`PRE_AUTH`] (shorter in tests).
	preauth: Duration,
	/// Authenticated connections, to close when the service stops.
	live:    Mutex<HashMap<u64, Conn>>,
	/// The next key in `live`.
	next:    AtomicU64,
}

/// Parsed `tern remote serve` arguments.
struct Args {
	/// `--user`.
	user:            bool,
	/// `--listen`.
	listen:          Option<SocketAddr>,
	/// `--access`.
	access:          Option<PathBuf>,
	/// `--authorized-keys` (user mode).
	authorized_keys: Option<PathBuf>,
	/// `--relay`, `--pkarr`; `None` with `--no-iroh`.
	iroh:            Option<Infra>,
}

/// Parses the arguments.
fn parse(args: &[String]) -> Result<Args, String> {
	let mut out = Args {
		user:            false,
		listen:          None,
		access:          None,
		authorized_keys: None,
		iroh:            None,
	};
	let mut infra = Infra::stencil();
	let mut no_iroh = false;
	let url = |flag: &str, value: &str| {
		if value == "none" {
			return Ok(None);
		}
		value
			.parse()
			.map(Some)
			.map_err(|e| format!("{flag}: {value:?}: {e}"))
	};
	let mut it = args.iter();
	while let Some(arg) = it.next() {
		let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
		match arg.as_str() {
			"--user" => out.user = true,
			"--listen" => out.listen = Some(value()?.parse().map_err(|e| format!("--listen: {e}"))?),
			"--access" => out.access = Some(PathBuf::from(value()?)),
			"--authorized-keys" => out.authorized_keys = Some(PathBuf::from(value()?)),
			"--relay" => {
				// A stock iroh-relay: it serves QUIC address discovery.
				infra.relay = url(arg, value()?)?;
				infra.qad = true;
			},
			"--pkarr" => infra.pkarr = url(arg, value()?)?,
			"--no-iroh" => no_iroh = true,
			other => return Err(format!("unknown argument {other}")),
		}
	}
	out.iroh = (!no_iroh).then_some(infra);
	if out.authorized_keys.is_some() && !out.user {
		return Err(String::from(
			"--authorized-keys is for --user; the system service reads each user's own",
		));
	}
	Ok(out)
}

/// `tern remote host-key`: the `--user` service's iroh endpoint id and
/// fingerprint as one JSON line, making the host key first if there is
/// none (what a cloud machine's bootstrap reports back).
pub(super) fn host_key_main(args: &[String]) -> ExitCode {
	if !args.is_empty() {
		eprintln!("usage: tern remote host-key");
		return ExitCode::from(2);
	}
	let fail = |message: &str| {
		eprintln!("tern remote host-key: {message}");
		ExitCode::FAILURE
	};
	let Some(dir) = crate::settings::config_dir() else {
		return fail("no config directory for the host key");
	};
	let key = match tls::HostKey::load_or_create(&dir) {
		Ok(key) => key,
		Err(error) => return fail(&format!("host key in {}: {error}", dir.display())),
	};
	println!(
		"{}",
		serde_json::json!({
			"endpoint_id": key.secret_key().public().to_string(),
			"fingerprint": key.fingerprint(),
		})
	);
	ExitCode::SUCCESS
}

/// `tern remote serve [--user] [--listen ADDR:PORT] [--access FILE]
/// [--authorized-keys FILE] [--relay URL|none] [--pkarr URL|none]
/// [--no-iroh]`.
pub(super) fn main(args: &[String]) -> ExitCode {
	let fail = |message: &str| {
		tracing::error!(error = message, "remote server startup failed");
		eprintln!("tern remote serve: {message}");
		ExitCode::FAILURE
	};
	let args = match parse(args) {
		Ok(args) => args,
		Err(error) => {
			eprintln!("tern remote serve: {error}");
			return ExitCode::from(2);
		},
	};
	// SAFETY: geteuid has no preconditions.
	let root = unsafe { libc::geteuid() } == 0;
	let (mode, key_dir) = if args.user {
		// The user's Tern settings have the last word on sharing their
		// sessions (the system service answers to its access policy alone).
		if !crate::settings::Settings::load().remote_hosts {
			return fail(
				"remote hosts are off in your Tern settings (Settings › Hosts › Remote hosts); turn \
				 them on to share your sessions",
			);
		}
		let Some(account) = Account::current() else {
			return fail("this user has no password database entry");
		};
		let policy = match &args.access {
			Some(path) => match Policy::load(path) {
				Ok(policy) => policy,
				Err(error) => return fail(&error),
			},
			None => Policy::own_keys(&account.name),
		};
		let authorized = args
			.authorized_keys
			.clone()
			.unwrap_or_else(|| account.home.join(".ssh/authorized_keys"));
		let Some(dir) = crate::settings::config_dir() else {
			return fail("no config directory for the host key");
		};
		(Mode::User { account, policy, authorized }, dir)
	} else {
		if !root {
			return fail("the system service runs as root; pass --user to serve only yourself");
		}
		let access = args
			.access
			.clone()
			.unwrap_or_else(|| PathBuf::from(policy::SYSTEM_PATH));
		if let Err(error) = Policy::load(&access) {
			return fail(&error);
		}
		(Mode::System { access }, PathBuf::from("/etc/tern"))
	};
	let host = match tls::HostKey::load_or_create(&key_dir) {
		Ok(host) => host,
		Err(error) => return fail(&format!("host key in {}: {error}", key_dir.display())),
	};
	let runtime = match tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
	{
		Ok(runtime) => runtime,
		Err(error) => return fail(&error.to_string()),
	};
	let server = Arc::new(Server {
		mode,
		host: identity::hostname(),
		limiter: Mutex::new(Limiter::default()),
		pending: Semaphore::new(MAX_PENDING),
		whois: Arc::new(Semaphore::new(MAX_WHOIS)),
		preauth: PRE_AUTH,
		live: Mutex::new(HashMap::new()),
		next: AtomicU64::new(0),
	});
	runtime.block_on(async move {
		use tokio::signal::unix::{SignalKind, signal};
		let (mut term, mut int) =
			match (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) {
				(Ok(term), Ok(int)) => (term, int),
				(Err(error), _) | (_, Err(error)) => return fail(&format!("signals: {error}")),
			};
		let config = match tls::server_config(&host, IDLE) {
			Ok(config) => config,
			Err(error) => return fail(&error.to_string()),
		};
		let endpoint = match bind(config, args.listen) {
			Ok(endpoint) => endpoint,
			Err(error) => return fail(&format!("listen: {error}")),
		};
		let overlay = match &args.iroh {
			Some(infra) => match overlay::server(host.secret_key(), infra, IDLE).await {
				Ok(overlay) => Some(overlay),
				Err(error) => return fail(&format!("iroh: {error}")),
			},
			None => None,
		};
		let bound = endpoint.local_addr().ok();
		let local = bound.map(|a| a.to_string()).unwrap_or_default();
		let port = bound.map_or(DEFAULT_PORT, |a| a.port());
		let id = host.secret_key().public();
		let name = |url: &Option<iroh::RelayUrl>| url.as_ref().map(ToString::to_string);
		let iroh = overlay
			.as_ref()
			.zip(args.iroh.as_ref())
			.map(|(overlay, infra)| {
				serde_json::json!({
					"relay": name(&infra.relay),
					"pkarr": name(&infra.pkarr),
					"sockets": overlay.bound_sockets().iter().map(ToString::to_string).collect::<Vec<_>>(),
				})
			});
		println!(
			"{}",
			serde_json::json!({
				"listening": local,
				"fingerprint": host.fingerprint(),
				"endpoint_id": id.to_string(),
				"iroh": iroh,
			})
		);
		let via = match &args.iroh {
			Some(infra) => {
				let or_none =
					|url: &Option<iroh::RelayUrl>| name(url).unwrap_or_else(|| String::from("none"));
				format!("relay {}, pkarr {}", or_none(&infra.relay), or_none(&infra.pkarr))
			},
			None => String::from("iroh off"),
		};
		eprintln!(
			"tern remote serve: listening on {local}, host key {}, endpoint id {id} ({via})",
			host.fingerprint()
		);
		eprintln!(
			"tern remote serve: clients need UDP {port} reachable here (e.g. over a tailnet); SSH \
			 and TCP tunnels don't carry it"
		);
		tracing::info!(address = %local, "remote server started");
		let direct = tokio::spawn(tracing::Instrument::instrument(
			accept_loop(Arc::clone(&server), endpoint.clone()),
			tracing::debug_span!("remote_accept"),
		));
		if let Some(overlay) = &overlay {
			tokio::spawn(tracing::Instrument::instrument(
				accept_iroh(Arc::clone(&server), overlay.clone()),
				tracing::debug_span!("remote_iroh_accept"),
			));
		}
		tokio::select! {
			_ = term.recv() => {},
			_ = int.recv() => {},
			_ = direct => return ExitCode::FAILURE,
		}
		tracing::info!("remote server stopping");
		eprintln!("tern remote serve: stopping");
		stop(&server, &endpoint, overlay.as_ref()).await;
		ExitCode::SUCCESS
	})
}

/// Closes every connection saying [`RESTARTING`] (clients reconnect at
/// once) and waits up to [`STOP_GRACE`] for the closes to go out.
#[tracing::instrument(level = "debug", skip_all, name = "remote_stop")]
async fn stop(server: &Server, direct: &Endpoint, overlay: Option<&iroh::Endpoint>) {
	let live: Vec<Conn> = server.live.lock().drain().map(|(_, conn)| conn).collect();
	for conn in live {
		conn.close(RESTARTING, b"restarting");
	}
	direct.close(RESTARTING.into(), b"restarting");
	let drained = async {
		let iroh = async {
			if let Some(overlay) = overlay {
				overlay.close().await;
			}
		};
		tokio::join!(direct.wait_idle(), iroh);
	};
	let _ = tokio::time::timeout(STOP_GRACE, drained).await;
}

/// Hands each connection `endpoint` accepts to [`handle`], refusing
/// rate-limited sources.
async fn accept_loop(server: Arc<Server>, endpoint: Endpoint) {
	while let Some(incoming) = endpoint.accept().await {
		let peer = incoming.remote_address();
		if server
			.limiter
			.lock()
			.blocked(peer.ip().into(), Instant::now())
		{
			incoming.refuse();
			continue;
		}
		tokio::spawn(tracing::Instrument::instrument(
			handle(Arc::clone(&server), Arriving::Direct(incoming)),
			tracing::debug_span!("remote_session", peer = %peer),
		));
	}
}

/// Hands each connection the iroh endpoint accepts to [`handle`], refusing
/// everyone while the global failure budget is spent (and relayed peers
/// whose endpoint id is blocked; the others are checked once their
/// handshake says who they are).
async fn accept_iroh(server: Arc<Server>, endpoint: iroh::Endpoint) {
	while let Some(incoming) = endpoint.accept().await {
		let now = Instant::now();
		let blocked = match incoming.remote_addr() {
			iroh::endpoint::IncomingAddr::Relay { endpoint_id, .. } => server
				.limiter
				.lock()
				.blocked(Source::Endpoint(*endpoint_id.as_bytes()), now),
			_ => server.limiter.lock().exhausted(now),
		};
		if blocked {
			incoming.refuse();
			continue;
		}
		tokio::spawn(tracing::Instrument::instrument(
			handle(Arc::clone(&server), Arriving::Iroh(incoming)),
			tracing::debug_span!("remote_session", kind = "iroh"),
		));
	}
}

/// A connection before its handshake, on either endpoint.
enum Arriving {
	/// On the direct endpoint.
	Direct(noq::Incoming),
	/// On the iroh endpoint.
	Iroh(iroh::endpoint::Incoming),
}

impl Arriving {
	/// Turns it away without a handshake.
	fn refuse(self) {
		match self {
			Self::Direct(incoming) => incoming.refuse(),
			Self::Iroh(incoming) => incoming.refuse(),
		}
	}

	/// Who it is from, as far as known before the handshake.
	fn peer(&self) -> Peer {
		match self {
			Self::Direct(incoming) => {
				Peer::Ip { remote: incoming.remote_address(), local: incoming.local_ip() }
			},
			Self::Iroh(incoming) => Peer::Arriving(match incoming.remote_addr() {
				iroh::endpoint::IncomingAddr::Ip(addr) => format!("{addr} via iroh"),
				iroh::endpoint::IncomingAddr::Relay { endpoint_id, .. } => {
					format!("{endpoint_id} via iroh (relay)")
				},
				other => format!("{other:?} via iroh"),
			}),
		}
	}
}

/// Who a connection is from: for the log, the limiter and identity hops.
#[derive(Clone)]
enum Peer {
	/// A direct connection: its address and the local address it reached.
	Ip {
		/// The client's address.
		remote: SocketAddr,
		/// This host's address it reached, when the platform says.
		local:  Option<IpAddr>,
	},
	/// An iroh connection past its handshake (its endpoint id is proven).
	Iroh(iroh::endpoint::Connection),
	/// An iroh connection still in its handshake, as the log names it.
	Arriving(String),
}

impl Peer {
	/// What its failures count against (`None`: nothing known yet).
	fn source(&self) -> Option<Source> {
		match self {
			Self::Ip { remote, .. } => Some(Source::Ip(remote.ip())),
			Self::Iroh(conn) => Some(Source::Endpoint(*conn.remote_id().as_bytes())),
			Self::Arriving(_) => None,
		}
	}

	/// Where it came from, for its identity hop and login record: the
	/// address, or `iroh:` and the endpoint id's first ten digits (a
	/// client's id is thrown away with its process; the log names it whole).
	fn origin(&self) -> String {
		match self {
			Self::Ip { remote, .. } => remote.ip().to_canonical().to_string(),
			Self::Iroh(conn) => format!("iroh:{}", conn.remote_id().fmt_short()),
			Self::Arriving(what) => what.clone(),
		}
	}
}

impl fmt::Display for Peer {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Ip { remote, .. } => write!(f, "{remote}"),
			Self::Iroh(conn) => {
				let relayed = conn
					.paths()
					.iter()
					.find(|p| p.is_selected())
					.is_none_or(|p| p.is_relay());
				let path = if relayed { "relay" } else { "direct" };
				write!(f, "{} via iroh ({path})", conn.remote_id())
			},
			Self::Arriving(what) => f.write_str(what),
		}
	}
}

impl Server {
	/// Counts a failed attempt from `peer`.
	fn failed(&self, peer: &Peer) {
		let now = Instant::now();
		let mut limiter = self.limiter.lock();
		match peer.source() {
			Some(source) => limiter.fail(source, now),
			None => limiter.fail_anonymous(now),
		}
	}

	/// Keeps `conn` among the live connections until the guard drops.
	fn track(self: &Arc<Self>, conn: &Conn) -> Tracked {
		let key = self.next.fetch_add(1, Ordering::Relaxed);
		self.live.lock().insert(key, conn.clone());
		Tracked { server: Arc::clone(self), key }
	}
}

/// A connection in [`Server::live`] while it lives.
struct Tracked {
	/// Whose.
	server: Arc<Server>,
	/// Its key.
	key:    u64,
}

impl Drop for Tracked {
	fn drop(&mut self) {
		self.server.live.lock().remove(&self.key);
	}
}

/// The endpoint on `listen`, else on [`DEFAULT_PORT`] of every address
/// (IPv6 dual-stack, IPv4 when that fails).
fn bind(config: noq::ServerConfig, listen: Option<SocketAddr>) -> io::Result<Endpoint> {
	if let Some(addr) = listen {
		return Endpoint::server(config, addr);
	}
	Endpoint::server(config.clone(), SocketAddr::from(([0u16; 8], DEFAULT_PORT)))
		.or_else(|_| Endpoint::server(config, SocketAddr::from(([0u8; 4], DEFAULT_PORT))))
}

/// A log line about `peer`: the operator's on standard error, as the
/// server always printed it, and the same in the log file.
fn log(peer: &Peer, message: &str) {
	let (peer, message) = (sanitize(&peer.to_string()), sanitize(message));
	tracing::info!(peer, "{message}");
	eprintln!("tern remote serve: {peer}: {message}");
}

/// Serves one connection from handshake to goodbye.
async fn handle(server: Arc<Server>, arriving: Arriving) {
	let Ok(permit) = server.pending.try_acquire() else {
		arriving.refuse();
		return;
	};
	let mut held = None;
	let first = arriving.peer();
	let admitted = tokio::time::timeout(server.preauth, preauth(&server, arriving, &mut held)).await;
	drop(permit);
	let Admitted { conn, peer, mut send, recv, authed } = match admitted {
		Ok(Some(admitted)) => admitted,
		Ok(None) => return,
		Err(_) => {
			let peer = held.as_ref().map_or(first, |(_, peer)| peer.clone());
			server.failed(&peer);
			log(&peer, "dropped: not authenticated in time");
			if let Some((conn, _)) = held {
				conn.close(1, b"too slow");
			}
			return;
		},
	};
	if let Some(source) = peer.source() {
		server.limiter.lock().succeed(source);
	}
	log(&peer, &format!("{} logged in", authed.identity.acting()));
	let _live = server.track(&conn);
	let (daemon, login) = match attach(&server, &authed, &peer).await {
		Ok(attached) => attached,
		Err(error) => {
			log(&peer, &format!("no session daemon for {}: {error}", authed.account.name));
			let denied = ServerMsg::Denied { reason: String::from("the session could not start") };
			let _ = proto::write_msg(&mut send, &denied).await;
			conn.close(2, b"no session");
			return;
		},
	};
	if proto::write_msg(&mut send, &ServerMsg::Accepted { identity: authed.identity.clone() })
		.await
		.is_ok()
	{
		let outcome = proxy(&conn, send, recv, daemon, authed.identity).await;
		log(
			&peer,
			&format!(
				"left ({})",
				outcome
					.err()
					.map_or_else(|| String::from("closed"), |e| e.to_string())
			),
		);
	}
	conn.close(0, b"bye");
	if let Some(mut child) = login {
		// Closing its input ends the login; reap it off the loop.
		drop(child.stdin.take());
		let pid = child.id();
		match tokio::task::spawn_blocking(move || child.wait()).await {
			Ok(Ok(status)) => {
				tracing::debug!(program = "tern", pid, status = %status, "login helper exited");
			},
			Ok(Err(error)) => tracing::warn!(pid, error = %error, "cannot reap login helper"),
			Err(error) => tracing::error!(pid, error = %error, "login helper reaper failed"),
		}
	}
}

/// An authenticated connection, its control stream and who it is.
struct Admitted {
	/// The connection.
	conn:   Conn,
	/// Whom it is from.
	peer:   Peer,
	/// The control stream's sending half.
	send:   SendStream,
	/// Its receiving half.
	recv:   RecvStream,
	/// Who authenticated.
	authed: Authed,
}

/// The pre-authentication part of [`handle`], which bounds it as a whole:
/// the handshake, the control stream, [`authenticate`], and on failure the
/// delayed denial. `held` gets the connection as soon as there is one, so
/// the caller can close it when the deadline cuts this short.
#[tracing::instrument(level = "debug", skip_all, name = "remote_preauth")]
async fn preauth(
	server: &Server,
	arriving: Arriving,
	held: &mut Option<(Conn, Peer)>,
) -> Option<Admitted> {
	let first = arriving.peer();
	let handshake = match arriving {
		Arriving::Direct(incoming) => incoming
			.await
			.map(|conn| (Conn::Direct(conn), first.clone()))
			.map_err(|e| e.to_string()),
		Arriving::Iroh(incoming) => incoming
			.await
			.map(|conn| (Conn::Iroh(conn.clone()), Peer::Iroh(conn)))
			.map_err(|e| e.to_string()),
	};
	let (conn, peer) = match handshake {
		Ok(connected) => connected,
		Err(error) => {
			log(&first, &format!("handshake failed: {error}"));
			return None;
		},
	};
	tracing::debug!(peer = %sanitize(&peer.to_string()), "remote connection accepted");
	*held = Some((conn.clone(), peer.clone()));
	// An iroh peer's endpoint id is known only now.
	if let (Peer::Iroh(_), Some(source)) = (&peer, peer.source())
		&& server.limiter.lock().blocked(source, Instant::now())
	{
		conn.close(1, b"denied");
		return None;
	}
	let Ok((mut send, mut recv)) = conn.accept_bi().await else {
		conn.close(0, b"no control stream");
		return None;
	};
	let outcome =
		tokio::time::timeout(HANDSHAKE, authenticate(server, &conn, &peer, &mut send, &mut recv))
			.await
			.unwrap_or_else(|_| Err(String::from("handshake timed out")));
	match outcome {
		Ok(authed) => Some(Admitted { conn, peer, send, recv, authed }),
		Err(why) => {
			server.failed(&peer);
			log(&peer, &format!("denied: {why}"));
			tokio::time::sleep(DENY_DELAY).await;
			let denied = ServerMsg::Denied { reason: String::from("permission denied") };
			let _ = proto::write_msg(&mut send, &denied).await;
			let _ = send.finish();
			let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
			conn.close(1, b"denied");
			None
		},
	}
}

/// An authenticated client.
struct Authed {
	/// Its chain, with the hop just verified.
	identity: Identity,
	/// The local user it acts as.
	account:  Account,
}

/// Runs the handshake on the control stream; `Err` says why (for the
/// log only).
#[tracing::instrument(level = "debug", skip_all, name = "remote_authenticate")]
async fn authenticate(
	server: &Server,
	conn: &Conn,
	peer: &Peer,
	send: &mut SendStream,
	recv: &mut RecvStream,
) -> Result<Authed, String> {
	let io = |e: io::Error| e.to_string();
	let ClientMsg::Hello { version, user, tailscale, keys, prior } =
		proto::read_client(recv).await.map_err(io)?
	else {
		return Err(String::from("did not start with hello"));
	};
	if version != proto::VERSION {
		tracing::info!(
			client = version,
			ours = proto::VERSION,
			"a client of another handshake version; serving what both know"
		);
	}
	let policy = server.policy()?;
	let from = peer.origin();
	// Tailscale only when the policy turns it on and the connection came in
	// directly over the Tailscale interface (a tailnet source address alone
	// can be spoofed from anywhere; iroh peers never count).
	let tailnet = match *peer {
		Peer::Ip { remote, local }
			if tailscale
				&& policy.tailscale()
				&& tailscale::is_tailnet(remote.ip())
				&& tailscale::arrived_on_tailnet(local) =>
		{
			Some(remote)
		},
		_ => None,
	};
	let lookup = if tailnet.is_some() {
		Arc::clone(&server.whois).try_acquire_owned().ok()
	} else {
		None
	};
	if tailnet.is_some() && lookup.is_none() {
		log(peer, "tailscale whois: too many lookups in progress");
	}
	if let (Some(permit), Some(remote)) = (lookup, tailnet) {
		let whois = tokio::task::spawn_blocking(move || {
			let _permit = permit;
			tailscale::whois(remote)
		})
		.await
		.map_err(|e| e.to_string())?;
		match whois {
			Ok(who) => {
				let target = user
					.clone()
					.or_else(|| server.default_user(&policy, Method::Tailscale, &who.principal));
				if let Some(account) = target
					.as_deref()
					.and_then(|u| server.admit(&policy, Method::Tailscale, &who.principal, u))
				{
					let node = who.node.split('.').next().unwrap_or_default();
					let from = if node.is_empty() {
						from
					} else {
						format!("{node} ({from})")
					};
					let hop =
						Hop::new(&who.principal, Method::Tailscale, &from, &server.host, &account.name);
					return Ok(Authed { identity: Identity::chain(prior, hop), account });
				}
				log(
					peer,
					&format!(
						"tailscale identity {} may not act as {}",
						who.principal,
						target.unwrap_or_default()
					),
				);
			},
			Err(error) => log(peer, &format!("tailscale whois: {error}")),
		}
	}
	// SSH keys: the first offered key that may act as the user and that
	// the user's authorized_keys lists gets the challenge.
	let mut offered = keys
		.iter()
		.take(MAX_KEYS)
		.enumerate()
		.filter_map(|(i, k)| Some((i, PublicKey::from_openssh(k).ok()?)));
	let chosen = offered.find_map(|(i, key)| {
		let fingerprint = auth::fingerprint(&key);
		let target = user
			.clone()
			.or_else(|| server.default_user(&policy, Method::SshKey, &fingerprint))?;
		let account = server.admit(&policy, Method::SshKey, &fingerprint, &target)?;
		let authorized = server.authorized_keys(&account);
		authorized
			.iter()
			.any(|a| a.key_data() == key.key_data())
			.then_some((i, key, account, authorized))
	});
	let Some((index, key, account, authorized)) = chosen else {
		return Err(format!(
			"no offered key may act as {}",
			user.as_deref().unwrap_or("the default user")
		));
	};
	let mut nonce = [0; 32];
	getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
	let challenge = ServerMsg::Challenge {
		nonce,
		key: u32::try_from(index).unwrap_or(u32::MAX),
		user: account.name.clone(),
	};
	proto::write_msg(send, &challenge).await.map_err(io)?;
	let ClientMsg::Proof { signature } = proto::read_client(recv).await.map_err(io)? else {
		return Err(String::from("answered the challenge with something else"));
	};
	let exporter = tls::exporter(conn).map_err(io)?;
	let message = auth::transcript(&exporter, &nonce, &account.name, &keys[index]);
	auth::verify(&key, &authorized, &signature, &message)
		.map_err(|why| format!("{why} ({})", auth::fingerprint(&key)))?;
	let hop = Hop::new(&auth::principal(&key), Method::SshKey, &from, &server.host, &account.name);
	Ok(Authed { identity: Identity::chain(prior, hop), account })
}

impl Server {
	/// The policy in force for this connection.
	fn policy(&self) -> Result<Policy, String> {
		match &self.mode {
			Mode::User { policy, .. } => Ok(policy.clone()),
			Mode::System { access } => Policy::load(access),
		}
	}

	/// Who `principal` acts as when it names nobody: the served user in
	/// user mode, else the policy's default.
	fn default_user(&self, policy: &Policy, method: Method, principal: &str) -> Option<String> {
		match &self.mode {
			Mode::User { account, .. } => Some(account.name.clone()),
			Mode::System { .. } => policy.default_user(method, principal).map(str::to_owned),
		}
	}

	/// The account `principal` may act as if the policy allows `user`
	/// (user mode: only the served user).
	fn admit(
		&self,
		policy: &Policy,
		method: Method,
		principal: &str,
		user: &str,
	) -> Option<Account> {
		let account = match &self.mode {
			Mode::User { account, .. } => Some(account.clone()),
			Mode::System { .. } => Account::lookup(user),
		};
		admit_resolved(policy, method, principal, user, account)
	}

	/// The keys that may log in as `account`: its `authorized_keys` (the
	/// system service, like sshd's `StrictModes`, ignores one others could
	/// have written, and reads the very file it checked).
	fn authorized_keys(&self, account: &Account) -> Vec<PublicKey> {
		match &self.mode {
			Mode::User { authorized, .. } => auth::authorized_keys(authorized),
			Mode::System { .. } => owned_authorized_keys(&account.home, account.uid)
				.map_or_else(Vec::new, |text| auth::parse_authorized_keys(&text)),
		}
	}
}

/// `account` — what the name `user` resolved to — if the policy lets
/// `principal` act as it: the rules see its canonical name and uid, so a
/// uid-0 alias is root to `*`, and a name the password database answers
/// under another spelling admits nobody.
fn admit_resolved(
	policy: &Policy,
	method: Method,
	principal: &str,
	user: &str,
	account: Option<Account>,
) -> Option<Account> {
	let account = account?;
	(account.name == user && policy.allows(method, principal, &account.name, account.uid))
		.then_some(account)
}

/// Opens `name` (relative to `dir` when given) with `flags` and checks the
/// opened file: owned by `uid` or root, writable by nobody else.
fn open_owned(
	dir: Option<&File>,
	name: &CStr,
	flags: libc::c_int,
	uid: libc::uid_t,
) -> io::Result<File> {
	use std::os::fd::AsRawFd as _;
	let flags = flags | libc::O_CLOEXEC;
	// SAFETY: a valid C string and, when given, a live directory fd.
	let fd = unsafe {
		match dir {
			Some(dir) => libc::openat(dir.as_raw_fd(), name.as_ptr(), flags),
			None => libc::open(name.as_ptr(), flags),
		}
	};
	if fd < 0 {
		return Err(io::Error::last_os_error());
	}
	// SAFETY: a fresh descriptor this function owns.
	let file = unsafe { File::from_raw_fd(fd) };
	let meta = file.metadata()?;
	if (meta.uid() != uid && meta.uid() != 0) || meta.mode() & 0o022 != 0 {
		return Err(io::Error::new(io::ErrorKind::PermissionDenied, "writable by others"));
	}
	Ok(file)
}

/// The text of `home/.ssh/authorized_keys` if only `uid` (or root) could
/// have written it, `.ssh` or `home`: each is checked as opened, and each
/// next one opened relative to the checked directory (no symlinks below
/// `home`), so nothing can be swapped in between the check and the read.
fn owned_authorized_keys(home: &Path, uid: libc::uid_t) -> Option<String> {
	let home = std::ffi::CString::new(home.as_os_str().as_bytes()).ok()?;
	let home = open_owned(None, &home, libc::O_RDONLY | libc::O_DIRECTORY, uid).ok()?;
	let ssh =
		open_owned(Some(&home), c".ssh", libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW, uid)
			.ok()?;
	let file = open_owned(
		Some(&ssh),
		c"authorized_keys",
		libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
		uid,
	)
	.ok()?;
	if !file.metadata().ok()?.is_file() {
		return None;
	}
	let mut text = String::new();
	file
		.take(MAX_AUTHORIZED_KEYS)
		.read_to_string(&mut text)
		.ok()?;
	Some(text)
}

/// The authenticated client's session daemon: found or started (user
/// mode), or through a real login (system mode; the helper stays until the
/// connection ends).
#[tracing::instrument(level = "debug", skip_all, name = "remote_attach")]
async fn attach(
	server: &Server,
	authed: &Authed,
	peer: &Peer,
) -> io::Result<(UnixStream, Option<Child>)> {
	match &server.mode {
		Mode::User { .. } => {
			let socket = crate::daemon::socket_path()
				.ok_or_else(|| io::Error::other("no directory for the daemon's socket"))?;
			if let Ok(stream) = UnixStream::connect(&socket).await {
				return Ok((stream, None));
			}
			crate::daemon::client::start_daemon(&std::env::current_exe()?, &socket)?;
			let deadline = Instant::now() + STARTUP;
			loop {
				match UnixStream::connect(&socket).await {
					Ok(stream) => return Ok((stream, None)),
					Err(error) if Instant::now() >= deadline => return Err(error),
					Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
				}
			}
		},
		Mode::System { .. } => {
			let (user, uid) = (authed.account.name.clone(), authed.account.uid);
			let identity = authed.identity.to_env();
			let from = peer.origin();
			let pam = server.policy().map_err(io::Error::other)?.pam();
			tokio::task::spawn_blocking(move || {
				let (socket, child) = login_helper(&user, &from, &identity, pam)?;
				let stream = login::connect_owned(&socket, uid)?;
				stream.set_nonblocking(true)?;
				Ok((stream, child))
			})
			.await
			.map_err(io::Error::other)?
			.and_then(|(stream, child)| Ok((UnixStream::from_std(stream)?, Some(child))))
		},
	}
}

/// Starts `tern remote login` for `user` and waits for its `ready SOCKET`.
#[tracing::instrument(level = "debug", skip_all, name = "remote_login_helper")]
fn login_helper(user: &str, from: &str, identity: &str, pam: Pam) -> io::Result<(PathBuf, Child)> {
	use std::io::BufRead as _;
	let pam = match pam {
		Pam::Required => "required",
		Pam::Optional => "optional",
	};
	let mut child = std::process::Command::new(std::env::current_exe()?)
		.args([
			"remote",
			"login",
			"--user",
			user,
			"--from",
			from,
			"--identity",
			identity,
			"--pam",
			pam,
		])
		.stdin(Stdio::piped())
		.stdout(Stdio::piped())
		.stderr(Stdio::inherit())
		.spawn()?;
	tracing::debug!(program = "tern", pid = child.id(), "login helper spawned");
	let mut line = String::new();
	if let Some(stdout) = child.stdout.take() {
		std::io::BufReader::new(stdout).read_line(&mut line)?;
	}
	match line.trim_end().split_once(' ') {
		Some(("ready", socket)) => Ok((PathBuf::from(socket), child)),
		other => {
			drop(child.stdin.take());
			let _ = child.wait();
			let why = other.map_or("the login helper said nothing", |(_, why)| why);
			Err(io::Error::other(format!("login: {why}")))
		},
	}
}

/// The reply streams of one connection besides control.
#[derive(Default)]
struct Lanes {
	/// Each stream's writer, by what it carries.
	open:   HashMap<Route, mpsc::UnboundedSender<Bytes>>,
	/// Screen sharing sessions the client closed: what they still report is
	/// dropped rather than opening their stream again (a client never reuses
	/// a session id).
	closed: HashSet<u64>,
}

/// Relays between the client and its daemon until either leaves: requests
/// up the control stream (the hello stamped with the verified identity),
/// replies down — each pane's and each screen sharing session's on its own
/// stream, the rest on control.
async fn proxy(
	conn: &Conn,
	send: SendStream,
	recv: RecvStream,
	daemon: UnixStream,
	identity: Identity,
) -> io::Result<()> {
	let (from_daemon, to_daemon) = daemon.into_split();
	let lanes = Mutex::new(Lanes::default());
	tokio::select! {
		result = upstream(recv, to_daemon, identity, &lanes) => result,
		result = downstream(conn, send, from_daemon, &lanes) => result,
	}
}

/// Client requests to the daemon; a screen sharing session's close also
/// finishes its stream (once what is queued on it went out).
#[tracing::instrument(level = "trace", skip_all, name = "remote_upstream")]
async fn upstream(
	mut recv: RecvStream,
	mut to_daemon: OwnedWriteHalf,
	identity: Identity,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let mut greeted = false;
	loop {
		let payload = Bytes::from(proto::read_frame(&mut recv, wire::MAX_FRAME).await?);
		// A newer protocol's request decodes to nothing here and passes
		// as it is: the daemon decides what it is.
		let request = Request::decode(payload.clone()).ok();
		let payload = stamp(payload, request.as_ref(), &identity, &mut greeted)?;
		if let Some(id) = request.as_ref().and_then(Request::closes_screen) {
			let mut lanes = lanes.lock();
			lanes.closed.insert(id);
			// The writer finishes the stream when its sender drops.
			lanes.open.remove(&Route::Screen(id));
		}
		proto::write_frame(&mut to_daemon, &payload).await?;
	}
}

/// A client request `payload` (decoded as `request`, `None` when this
/// build cannot read it) as the daemon hears it: the first must be a
/// hello, and every hello carries the identity verified here (the client
/// cannot claim one, nor skip the hello and act as the daemon's local
/// user).
///
/// # Errors
/// When a request comes before the hello.
fn stamp(
	payload: Bytes,
	request: Option<&Request>,
	identity: &Identity,
	greeted: &mut bool,
) -> io::Result<Bytes> {
	match request {
		Some(Request::Hello { version, kind, window, fresh, .. }) => {
			*greeted = true;
			let hello = Request::Hello {
				version:  *version,
				identity: Some(identity.clone()),
				kind:     *kind,
				window:   window.clone(),
				fresh:    *fresh,
			};
			Ok(Bytes::from(hello.encode()))
		},
		_ if !*greeted => {
			Err(io::Error::new(io::ErrorKind::InvalidData, "a request before the hello"))
		},
		_ => Ok(payload),
	}
}

/// Daemon replies to the client's streams.
#[tracing::instrument(level = "trace", skip_all, name = "remote_downstream")]
async fn downstream(
	conn: &Conn,
	send: SendStream,
	mut from_daemon: OwnedReadHalf,
	lanes: &Mutex<Lanes>,
) -> io::Result<()> {
	let control = writer(async move { Ok(send) });
	loop {
		let payload = Bytes::from(proto::read_frame(&mut from_daemon, wire::MAX_FRAME).await?);
		// A reply this build cannot read goes down control: the client
		// decides what it is.
		let Some(route) = Reply::decode(payload.clone()).ok().and_then(|r| r.route()) else {
			control
				.send(payload)
				.map_err(|_| io::Error::other("the control stream closed"))?;
			continue;
		};
		let mut lanes = lanes.lock();
		if let Route::Screen(id) = route
			&& lanes.closed.contains(&id)
		{
			continue;
		}
		let stream = lanes.open.entry(route).or_insert_with(|| {
			let (Route::Pane(id) | Route::Screen(id)) = route;
			let conn = conn.clone();
			writer(async move {
				let mut stream = conn.open_uni().await.map_err(io::Error::other)?;
				stream
					.write_all(&id.to_le_bytes())
					.await
					.map_err(io::Error::other)?;
				Ok(stream)
			})
		});
		// A stream the client stopped only loses that pane or screen.
		let _ = stream.send(payload);
	}
}

/// A task writing frames to the stream `open` yields, fed by the returned
/// channel (so one slow stream never holds up the others).
fn writer(
	open: impl Future<Output = io::Result<SendStream>> + Send + 'static,
) -> mpsc::UnboundedSender<Bytes> {
	let (tx, mut rx) = mpsc::unbounded_channel::<Bytes>();
	tokio::spawn(tracing::Instrument::instrument(
		async move {
			let mut stream = match open.await {
				Ok(stream) => stream,
				Err(error) => {
					tracing::debug!(kind = ?error.kind(), "cannot open remote reply stream");
					return;
				},
			};
			while let Some(frame) = rx.recv().await {
				if let Err(error) = proto::write_frame(&mut stream, &frame).await {
					tracing::debug!(kind = ?error.kind(), "remote reply writer ended");
					return;
				}
			}
			let _ = stream.finish();
		},
		tracing::trace_span!("remote_writer"),
	));
	tx
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn arguments_parse_and_authorized_keys_are_user_mode_only() {
		let args = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
		let parsed = parse(&args(&["--user", "--listen", "127.0.0.1:0", "--authorized-keys", "/k"]))
			.expect("parses");
		assert!(parsed.user);
		assert_eq!(parsed.listen, Some(SocketAddr::from(([127, 0, 0, 1], 0))));
		assert_eq!(parsed.authorized_keys.as_deref(), Some(Path::new("/k")));
		assert!(parse(&args(&["--authorized-keys", "/k"])).is_err());
		assert!(parse(&args(&["--listen", "nowhere"])).is_err());
		assert!(parse(&args(&["--bogus"])).is_err());
		// iroh is on with Stencil's infrastructure unless told otherwise.
		let infra = parsed.iroh.expect("iroh on");
		assert_eq!(infra.relay.map(|u| u.to_string()).as_deref(), Some("https://iroh.stencil.so/"));
		// Stencil's relay (behind an HTTP proxy) is not probed for the public
		// address; a relay of one's own is.
		assert!(!infra.qad);
		let own = parse(&args(&["--relay", "https://relay.example/"])).expect("parses");
		assert!(own.iroh.expect("iroh on").qad);
		let direct = parse(&args(&["--relay", "none", "--pkarr", "none"])).expect("parses");
		let infra = direct.iroh.expect("iroh on");
		assert!(infra.relay.is_none() && infra.pkarr.is_none());
		assert!(parse(&args(&["--no-iroh"])).expect("parses").iroh.is_none());
		assert!(parse(&args(&["--relay", "not a url"])).is_err());
	}

	#[test]
	fn authorized_keys_writable_by_others_do_not_count() {
		use std::os::unix::fs::PermissionsExt as _;
		let chmod = |p: &Path, mode: u32| {
			std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).expect("chmod");
		};
		let dir = tempfile::tempdir().expect("tmp");
		let home = dir.path().join("home");
		let ssh = home.join(".ssh");
		std::fs::create_dir_all(&ssh).expect("mkdir");
		chmod(&home, 0o755);
		chmod(&ssh, 0o700);
		let file = ssh.join("authorized_keys");
		std::fs::write(&file, "keys\n").expect("write");
		chmod(&file, 0o600);
		// SAFETY: getuid has no preconditions.
		let me = unsafe { libc::getuid() };
		assert_eq!(owned_authorized_keys(&home, me).as_deref(), Some("keys\n"));
		assert_eq!(owned_authorized_keys(&home, me + 1), None, "someone else's file");
		chmod(&file, 0o666);
		assert_eq!(owned_authorized_keys(&home, me), None, "a world-writable file");
		chmod(&file, 0o600);
		chmod(&ssh, 0o770);
		assert_eq!(owned_authorized_keys(&home, me), None, "a group-writable .ssh");
		chmod(&ssh, 0o700);
		chmod(&home, 0o775);
		assert_eq!(owned_authorized_keys(&home, me), None, "a group-writable home");
		chmod(&home, 0o755);
		// A symlinked .ssh or authorized_keys is never followed, whoever
		// owns the target.
		let elsewhere = dir.path().join("elsewhere");
		std::fs::create_dir(&elsewhere).expect("mkdir");
		chmod(&elsewhere, 0o700);
		std::fs::write(elsewhere.join("authorized_keys"), "planted\n").expect("write");
		chmod(&elsewhere.join("authorized_keys"), 0o600);
		std::fs::remove_file(&file).expect("rm");
		std::os::unix::fs::symlink(elsewhere.join("authorized_keys"), &file).expect("symlink");
		assert_eq!(owned_authorized_keys(&home, me), None, "a symlinked file");
		std::fs::remove_file(&file).expect("rm");
		std::fs::remove_dir(&ssh).expect("rmdir");
		std::os::unix::fs::symlink(&elsewhere, &ssh).expect("symlink");
		assert_eq!(owned_authorized_keys(&home, me), None, "a symlinked .ssh");
	}

	/// An account for [`admit_resolved`].
	fn account(name: &str, uid: libc::uid_t) -> Account {
		Account {
			name: name.to_owned(),
			uid,
			gid: uid,
			home: PathBuf::from("/nonexistent"),
			shell: PathBuf::from("/bin/sh"),
		}
	}

	#[test]
	fn root_rules_apply_to_the_resolved_uid_not_the_spelling() {
		let wildcard =
			Policy::parse("[[allow]]\nidentity = \"*\"\nusers = [\"*\"]\n").expect("parses");
		let key = |user: &str, resolved: Option<Account>| {
			admit_resolved(&wildcard, Method::SshKey, "SHA256:k", user, resolved)
		};
		assert_eq!(key("can", Some(account("can", 501))), Some(account("can", 501)));
		assert_eq!(key("toor", Some(account("toor", 0))), None, "a uid-0 alias is root to `*`");
		assert_eq!(key("root", Some(account("root", 0))), None);
		assert_eq!(
			key("Can", Some(account("can", 501))),
			None,
			"the password database answered another name"
		);
		assert_eq!(key("nobody-here", None), None);
		let explicit =
			Policy::parse("[[allow]]\nidentity = \"SHA256:k\"\nusers = [\"toor\"]\n").expect("parses");
		assert_eq!(
			admit_resolved(&explicit, Method::SshKey, "SHA256:k", "toor", Some(account("toor", 0))),
			Some(account("toor", 0))
		);
	}

	#[test]
	fn remote_clients_must_say_hello_before_anything_else() {
		let identity = Identity {
			hops: vec![Hop::new("SHA256:k", Method::SshKey, "192.0.2.1", "server", "can")],
		};
		let mut greeted = false;
		let mut stamp = |payload: &Bytes| {
			let request = Request::decode(payload.clone()).ok();
			stamp(payload.clone(), request.as_ref(), &identity, &mut greeted)
		};
		let whoami = Bytes::from(Request::Whoami { pane: 1 }.encode());
		assert!(stamp(&whoami).is_err(), "no requests before the hello");
		let cli = wire::ClientKind::Cli;
		let claimed = Bytes::from(
			Request::Hello {
				version:  wire::VERSION,
				identity: Some(Identity::local()),
				kind:     cli,
				window:   String::from("2"),
				fresh:    false,
			}
			.encode(),
		);
		let heard = stamp(&claimed).expect("hello passes");
		assert_eq!(
			Request::decode(heard),
			Ok(Request::Hello {
				version:  wire::VERSION,
				identity: Some(identity.clone()),
				kind:     cli,
				window:   String::from("2"),
				fresh:    false,
			})
		);
		assert_eq!(stamp(&whoami).expect("after the hello"), whoami);
	}

	#[test]
	fn a_stalled_denial_frees_its_handshake_slot_by_the_deadline() {
		let dir = tempfile::tempdir().expect("tmp");
		let host = tls::HostKey::load_or_create(dir.path()).expect("host key");
		let fingerprint = host.fingerprint().to_owned();
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_all()
			.build()
			.expect("runtime");
		runtime.block_on(async move {
			let server = Arc::new(Server {
				mode:    Mode::User {
					account:    Account::current().expect("an account"),
					policy:     Policy::default(),
					authorized: dir.path().join("none"),
				},
				host:    String::from("test"),
				limiter: Mutex::new(Limiter::default()),
				pending: Semaphore::new(1),
				whois:   Arc::new(Semaphore::new(1)),
				preauth: Duration::from_secs(3),
				live:    Mutex::new(HashMap::new()),
				next:    AtomicU64::new(0),
			});
			let endpoint = Endpoint::server(
				tls::server_config(&host, IDLE).expect("config"),
				SocketAddr::from(([127, 0, 0, 1], 0)),
			)
			.expect("bind");
			let addr = endpoint.local_addr().expect("addr");
			tokio::spawn(accept_loop(server, endpoint));
			let config = |window: Option<u32>| {
				let mut config = tls::client_config(vec![fingerprint.clone()], Arc::default(), IDLE)
					.expect("client config");
				if let Some(window) = window {
					let mut transport = noq::TransportConfig::default();
					transport.keep_alive_interval(Some(Duration::from_millis(500)));
					transport.stream_receive_window(noq::VarInt::from_u32(window));
					config.transport_config(Arc::new(transport));
				}
				config
			};
			let client = Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).expect("client");
			// Another handshake version is served all the same; with no
			// key and no Tailscale it is denied.
			let keyless_hello = ClientMsg::Hello {
				version:   u32::MAX,
				user:      None,
				tailscale: false,
				keys:      Vec::new(),
				prior:     Vec::new(),
			};
			// The first client takes the only slot, is denied, and gives
			// the denial no room to arrive.
			let stalled = client
				.connect_with(config(Some(0)), addr, "tern")
				.expect("connect")
				.await
				.expect("handshake");
			let (mut send, _recv) = stalled.open_bi().await.expect("stream");
			proto::write_msg(&mut send, &keyless_hello)
				.await
				.expect("hello");
			tokio::time::sleep(Duration::from_millis(300)).await;
			let crowded = client
				.connect_with(config(None), addr, "tern")
				.expect("connect")
				.await;
			assert!(crowded.is_err(), "the slot is taken meanwhile");
			// Past the deadline the stalled connection is gone and the slot
			// serves the next client.
			tokio::time::sleep(Duration::from_secs(4)).await;
			let next = client
				.connect_with(config(None), addr, "tern")
				.expect("connect")
				.await
				.expect("admitted to the handshake");
			let (mut send, mut recv) = next.open_bi().await.expect("stream");
			proto::write_msg(&mut send, &keyless_hello)
				.await
				.expect("hello");
			let answer = tokio::time::timeout(Duration::from_secs(5), proto::read_server(&mut recv))
				.await
				.expect("in time")
				.expect("an answer");
			assert!(matches!(answer, ServerMsg::Denied { .. }), "{answer:?}");
			assert!(
				tokio::time::timeout(Duration::from_secs(2), stalled.closed())
					.await
					.is_ok(),
				"the stalled one was closed"
			);
		});
	}
}
