//! The pre-authentication gate in front of every connection a server
//! accepts, on its direct endpoint and its iroh one.
//!
//! Before a connection proves who is behind it, it costs the server a
//! handshake and some memory, so the gate bounds what it can cost:
//! - a source the failed-authentication [`Limiter`] blocks is refused before
//!   its handshake ([`Gate::accept_direct`], [`Gate::accept_iroh`]; an iroh
//!   peer arriving directly is checked once its handshake proves its id);
//! - at most [`GateOpts::max_pending`] connections are between their first
//!   packet and the end of their pre-authentication at once, the others are
//!   refused;
//! - one absolute deadline, [`GateOpts::pre_auth`], covers the handshake and
//!   the application's authentication, its denial included; a connection past
//!   it is closed `1 too slow` and counted as a failure ([`Gate::preauth`]).
//!
//! The gate also keeps the authenticated connections ([`Gate::track`]), so
//! a stopping server can tell each that it will be back ([`Gate::stop`]).

use std::{
	collections::HashMap,
	fmt, io,
	net::{IpAddr, SocketAddr},
	sync::{
		Arc,
		atomic::{AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use tokio::sync::Semaphore;

use crate::{
	Conn, close,
	limit::{Limiter, Source},
};

/// How long a stopping server waits for its closes to go out: what the
/// embedding application passes to [`Gate::stop`] (and may give its
/// runtime's shutdown).
pub const STOP_GRACE: Duration = Duration::from_secs(1);

/// The gate's bounds, chosen by the embedding application when it makes
/// its [`Gate`]; [`Default`] is what a server facing the internet wants.
#[derive(Clone, Copy, Debug)]
pub struct GateOpts {
	/// Connections at once between their first packet and the end of their
	/// pre-authentication; one more is refused. Default 64.
	pub max_pending: usize,
	/// How long a connection may take from its first packet until it is
	/// authenticated or has heard it is denied: the application's own
	/// authentication timeout, [`deny_delay`](Self::deny_delay) and room
	/// for the TLS handshake and the denial. Past it the connection is
	/// closed, whatever it is waiting for, and its slot freed. Default 15 s.
	pub pre_auth:    Duration,
	/// How long a failed attempt waits before it hears it is denied, so
	/// every cause sounds the same ([`Gate::deny_delay`]). Default 1 s.
	pub deny_delay:  Duration,
}

impl Default for GateOpts {
	fn default() -> Self {
		Self {
			max_pending: 64,
			pre_auth:    Duration::from_secs(15),
			deny_delay:  Duration::from_secs(1),
		}
	}
}

/// A connection before its handshake, on either endpoint: what the accept
/// loops hand the embedding application, which passes it to
/// [`Gate::preauth`].
pub enum Arriving {
	/// On the direct endpoint.
	Direct(noq::Incoming),
	/// On the iroh endpoint.
	Iroh(iroh::endpoint::Incoming),
}

impl Arriving {
	/// Turns it away without a handshake.
	pub fn refuse(self) {
		match self {
			Self::Direct(incoming) => incoming.refuse(),
			Self::Iroh(incoming) => incoming.refuse(),
		}
	}

	/// Who it is from, as far as known before the handshake.
	pub fn peer(&self) -> PeerAddr {
		match self {
			Self::Direct(incoming) => {
				PeerAddr::Ip { remote: incoming.remote_address(), local: incoming.local_ip() }
			},
			Self::Iroh(incoming) => PeerAddr::Arriving(match incoming.remote_addr() {
				iroh::endpoint::IncomingAddr::Ip(addr) => format!("{addr} via iroh"),
				iroh::endpoint::IncomingAddr::Relay { endpoint_id, .. } => {
					format!("{endpoint_id} via iroh (relay)")
				},
				other => format!("{other:?} via iroh"),
			}),
		}
	}
}

/// Who a connection is from: for the log, the limiter and the embedding
/// application's records of who connected from where.
#[derive(Clone)]
pub enum PeerAddr {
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

impl PeerAddr {
	/// How it reached this host, for the log.
	pub const fn transport(&self) -> &'static str {
		match self {
			Self::Ip { .. } => "UDP",
			Self::Iroh(_) | Self::Arriving(_) => "iroh",
		}
	}

	/// What its failures count against (`None`: nothing known yet).
	pub fn source(&self) -> Option<Source> {
		match self {
			Self::Ip { remote, .. } => Some(Source::Ip(remote.ip())),
			Self::Iroh(conn) => Some(Source::Endpoint(*conn.remote_id().as_bytes())),
			Self::Arriving(_) => None,
		}
	}

	/// Where it came from, for an identity hop or login record: the
	/// address, or `iroh:` and the endpoint id's first ten digits (a
	/// client's id is thrown away with its process; the log names it whole).
	pub fn origin(&self) -> String {
		match self {
			Self::Ip { remote, .. } => remote.ip().to_canonical().to_string(),
			Self::Iroh(conn) => format!("iroh:{}", conn.remote_id().fmt_short()),
			Self::Arriving(what) => what.clone(),
		}
	}
}

impl fmt::Display for PeerAddr {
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

/// A connection through [`Gate::preauth`]: authenticated by the embedding
/// application, which goes on to serve it.
pub struct Admitted<T> {
	/// The connection.
	pub conn:  Conn,
	/// Whom it is from.
	pub peer:  PeerAddr,
	/// What the application's authentication returned.
	pub value: T,
}

/// Why a connection did not get through [`Gate::preauth`]: what the
/// embedding application logs, if anything.
///
/// The gate has closed or refused
/// the connection already, except after [`Auth`](Self::Auth), which the
/// application's authentication handles itself.
pub enum PreAuthError<E> {
	/// Every pending slot is taken: refused without a handshake.
	Refused,
	/// The QUIC/TLS handshake failed.
	Handshake {
		/// Whom it was from, as known before the handshake.
		peer:  PeerAddr,
		/// Why it failed.
		error: String,
	},
	/// An iroh peer whose handshake proved an id the limiter blocks: closed
	/// `1 denied`.
	Blocked {
		/// Whom it is from.
		peer: PeerAddr,
	},
	/// The application's authentication failed.
	Auth(E),
	/// [`GateOpts::pre_auth`] passed first: counted as a failure, and the
	/// connection (if its handshake got that far) closed `1 too slow`.
	TimedOut {
		/// Whom it is from, as far as known.
		peer: PeerAddr,
	},
}

/// The pre-authentication gate of one server (see the [module docs](self)):
/// made once by the embedding application, shared by its accept loops and
/// every connection's task.
pub struct Gate {
	/// Failed attempts by source.
	limiter:    Mutex<Limiter>,
	/// Bounds connections in pre-authentication.
	pending:    Semaphore,
	/// [`GateOpts::pre_auth`].
	pre_auth:   Duration,
	/// [`GateOpts::deny_delay`].
	deny_delay: Duration,
	/// Authenticated connections, to close when the server stops.
	live:       Mutex<HashMap<u64, Conn>>,
	/// The next key in `live`.
	next:       AtomicU64,
}

impl Gate {
	/// A gate with `opts`' bounds and no failures counted.
	pub fn new(opts: GateOpts) -> Arc<Self> {
		Arc::new(Self {
			limiter:    Mutex::new(Limiter::default()),
			pending:    Semaphore::new(opts.max_pending),
			pre_auth:   opts.pre_auth,
			deny_delay: opts.deny_delay,
			live:       Mutex::new(HashMap::new()),
			next:       AtomicU64::new(0),
		})
	}

	/// [`GateOpts::deny_delay`]: how long the application's authentication
	/// waits, once it failed, before it says "denied".
	pub const fn deny_delay(&self) -> Duration {
		self.deny_delay
	}

	/// Hands each connection `endpoint` accepts to `on`, refusing
	/// rate-limited sources, until the endpoint closes. `on` runs on the
	/// loop: it spawns the connection's task (under the application's own
	/// tracing span), which calls [`Gate::preauth`].
	pub async fn accept_direct(&self, endpoint: &noq::Endpoint, on: impl Fn(Arriving)) {
		while let Some(incoming) = endpoint.accept().await {
			let peer = incoming.remote_address();
			if self
				.limiter
				.lock()
				.blocked(peer.ip().into(), Instant::now())
			{
				incoming.refuse();
				continue;
			}
			on(Arriving::Direct(incoming));
		}
	}

	/// Hands each connection the iroh `endpoint` accepts to `on` (as
	/// [`Gate::accept_direct`] does), refusing everyone while the global
	/// failure budget is spent (and relayed peers whose endpoint id is
	/// blocked; the others are checked once their handshake says who they
	/// are).
	pub async fn accept_iroh(&self, endpoint: &iroh::Endpoint, on: impl Fn(Arriving)) {
		while let Some(incoming) = endpoint.accept().await {
			let now = Instant::now();
			let blocked = match incoming.remote_addr() {
				iroh::endpoint::IncomingAddr::Relay { endpoint_id, .. } => self
					.limiter
					.lock()
					.blocked(Source::Endpoint(*endpoint_id.as_bytes()), now),
				_ => self.limiter.lock().exhausted(now),
			};
			if blocked {
				incoming.refuse();
				continue;
			}
			on(Arriving::Iroh(incoming));
		}
	}

	/// Takes `arriving` through pre-authentication: a pending slot (none
	/// free: refused), the handshake, the limiter for an iroh peer's proven
	/// id, then `auth` (the application's authentication on the
	/// connection), all under [`GateOpts::pre_auth`]. The slot is freed when
	/// this returns, before the connection is served. A failed `auth` is
	/// the application's to count ([`Gate::failed`]) and to answer; a
	/// successful one, to forget ([`Gate::succeeded`]).
	pub async fn preauth<T, E, F, Fut>(
		&self,
		arriving: Arriving,
		auth: F,
	) -> Result<Admitted<T>, PreAuthError<E>>
	where
		F: FnOnce(Conn, PeerAddr) -> Fut,
		Fut: Future<Output = Result<T, E>>,
	{
		let Ok(permit) = self.pending.try_acquire() else {
			arriving.refuse();
			return Err(PreAuthError::Refused);
		};
		let mut held = None;
		let first = arriving.peer();
		let admitted =
			tokio::time::timeout(self.pre_auth, self.admit(arriving, &mut held, auth)).await;
		drop(permit);
		if let Ok(admitted) = admitted {
			admitted
		} else {
			let peer = held.as_ref().map_or(first, |(_, peer)| peer.clone());
			self.failed(&peer);
			if let Some((conn, _)) = held {
				conn.close(close::DENIED, b"too slow");
			}
			Err(PreAuthError::TimedOut { peer })
		}
	}

	/// The part of [`Gate::preauth`] under its deadline. `held` gets the
	/// connection as soon as there is one, so the caller can close it when
	/// the deadline cuts this short.
	async fn admit<T, E, F, Fut>(
		&self,
		arriving: Arriving,
		held: &mut Option<(Conn, PeerAddr)>,
		auth: F,
	) -> Result<Admitted<T>, PreAuthError<E>>
	where
		F: FnOnce(Conn, PeerAddr) -> Fut,
		Fut: Future<Output = Result<T, E>>,
	{
		let first = arriving.peer();
		let handshake = match arriving {
			Arriving::Direct(incoming) => incoming
				.await
				.map(|conn| (Conn::Direct(conn), first.clone()))
				.map_err(|e| e.to_string()),
			Arriving::Iroh(incoming) => incoming
				.await
				.map(|conn| (Conn::Iroh(conn.clone()), PeerAddr::Iroh(conn)))
				.map_err(|e| e.to_string()),
		};
		let (conn, peer) = match handshake {
			Ok(connected) => connected,
			Err(error) => return Err(PreAuthError::Handshake { peer: first, error }),
		};
		// Neither an address nor a proven endpoint id is the client's to
		// choose: the line needs no sanitizing.
		tracing::debug!(peer = %peer, "remote connection accepted");
		*held = Some((conn.clone(), peer.clone()));
		// An iroh peer's endpoint id is known only now.
		if let (PeerAddr::Iroh(_), Some(source)) = (&peer, peer.source())
			&& self.limiter.lock().blocked(source, Instant::now())
		{
			conn.close(close::DENIED, b"denied");
			return Err(PreAuthError::Blocked { peer });
		}
		match auth(conn.clone(), peer.clone()).await {
			Ok(value) => Ok(Admitted { conn, peer, value }),
			Err(error) => Err(PreAuthError::Auth(error)),
		}
	}

	/// Counts a failed attempt from `peer`.
	pub fn failed(&self, peer: &PeerAddr) {
		let now = Instant::now();
		let mut limiter = self.limiter.lock();
		match peer.source() {
			Some(source) => limiter.fail(source, now),
			None => limiter.fail_anonymous(now),
		}
	}

	/// Forgets the failures of `peer`'s source: it authenticated.
	pub fn succeeded(&self, peer: &PeerAddr) {
		if let Some(source) = peer.source() {
			self.limiter.lock().succeed(source);
		}
	}

	/// Counts a failed attempt against `source` itself rather than the
	/// address a connection came from: the node runtime counts a refused
	/// node by its id, as peers behind one NAT (or on one loopback) share an
	/// address.
	pub fn fail_source(&self, source: Source) {
		self.limiter.lock().fail(source, Instant::now());
	}

	/// Whether the limiter refuses `source` now ([`Gate::fail_source`]'s
	/// count, or the global budget spent): the node runtime asks before it
	/// consults its admission.
	pub fn blocked_source(&self, source: Source) -> bool {
		self.limiter.lock().blocked(source, Instant::now())
	}

	/// Forgets `source`'s failures: the node runtime delivered one of its
	/// connections.
	pub fn succeed_source(&self, source: Source) {
		self.limiter.lock().succeed(source);
	}

	/// Keeps `conn` among the live connections until the guard drops.
	pub fn track(self: &Arc<Self>, conn: &Conn) -> Tracked {
		let key = self.next.fetch_add(1, Ordering::Relaxed);
		self.live.lock().insert(key, conn.clone());
		Tracked { gate: Arc::clone(self), key }
	}

	/// Closes every live connection, and the `direct` endpoint, saying
	/// [`close::RESTARTING`] (clients reconnect at once), closes `overlay`,
	/// and waits up to `grace` for the closes to go out: a stopping
	/// server's last act.
	pub async fn stop(
		&self,
		direct: &noq::Endpoint,
		overlay: Option<&iroh::Endpoint>,
		grace: Duration,
	) {
		let live: Vec<Conn> = self.live.lock().drain().map(|(_, conn)| conn).collect();
		for conn in live {
			conn.close(close::RESTARTING, b"restarting");
		}
		direct.close(close::RESTARTING.into(), b"restarting");
		let drained = async {
			let iroh = async {
				if let Some(overlay) = overlay {
					overlay.close().await;
				}
			};
			tokio::join!(direct.wait_idle(), iroh);
		};
		let _ = tokio::time::timeout(grace, drained).await;
	}
}

/// A connection among [`Gate::track`]'s live ones while it lives.
pub struct Tracked {
	/// Whose.
	gate: Arc<Gate>,
	/// Its key.
	key:  u64,
}

impl Drop for Tracked {
	fn drop(&mut self) {
		self.gate.live.lock().remove(&self.key);
	}
}

/// The server endpoint on `listen`, else on `default_port` of every
/// address (IPv6 dual-stack, IPv4 when that fails).
///
/// # Errors
/// The address cannot be bound (in use, not this host's).
pub fn bind_dual_stack(
	config: noq::ServerConfig,
	listen: Option<SocketAddr>,
	default_port: u16,
) -> io::Result<noq::Endpoint> {
	if let Some(addr) = listen {
		return noq::Endpoint::server(config, addr);
	}
	noq::Endpoint::server(config.clone(), SocketAddr::from(([0u16; 8], default_port)))
		.or_else(|_| noq::Endpoint::server(config, SocketAddr::from(([0u8; 4], default_port))))
}

#[cfg(test)]
mod tests {
	use tokio::sync::mpsc;

	use super::*;
	use crate::{
		NodeKey, limit,
		tls::{self, TlsOpts},
	};

	/// The server name clients dial (the pinned key is what is checked).
	const NAME: &str = "stencil-node";

	/// Every test endpoint's protocol options.
	fn opts() -> TlsOpts {
		TlsOpts {
			alpns:           vec![b"test".as_slice()],
			idle:            Duration::from_secs(30),
			bidi:            2,
			uni:             0,
			early_data:      false,
			client_auth:     tls::ClientAuth::Off,
			max_udp_payload: tls::DEFAULT_UDP_PAYLOAD,
		}
	}

	/// A server endpoint on loopback with a fresh key, a client endpoint,
	/// and a client configuration trusting that key.
	fn endpoints() -> (noq::Endpoint, noq::Endpoint, noq::ClientConfig) {
		let key = NodeKey::generate_ephemeral().expect("key");
		let config = tls::server_config(&key, &opts()).expect("server config");
		let server =
			noq::Endpoint::server(config, SocketAddr::from(([127, 0, 0, 1], 0))).expect("bind");
		let client = noq::Endpoint::client(SocketAddr::from(([127, 0, 0, 1], 0))).expect("client");
		let trusted = vec![key.fingerprint().to_owned()];
		let trusting = tls::client_config(trusted, Arc::default(), &opts()).expect("client config");
		(server, client, trusting)
	}

	/// A connection from `client` to `addr`, through its handshake.
	async fn dial(
		client: &noq::Endpoint,
		config: &noq::ClientConfig,
		addr: SocketAddr,
	) -> Result<noq::Connection, noq::ConnectionError> {
		client
			.connect_with(config.clone(), addr, NAME)
			.expect("connect")
			.await
	}

	/// Whether `error` is the server refusing the connection.
	fn refused(error: &noq::ConnectionError) -> bool {
		matches!(
			error,
			noq::ConnectionError::ConnectionClosed(close)
				if close.error_code == noq::TransportErrorCode::CONNECTION_REFUSED
		)
	}

	/// What the gate made of one connection.
	struct Outcome {
		/// How long from the accept loop handing it over until
		/// [`Gate::preauth`] returned.
		took: Duration,
		/// How it ended: `admitted`, `refused`, `handshake`, `blocked`,
		/// `auth` or `timed out`.
		how:  &'static str,
	}

	/// Serves `endpoint` behind `gate`: each connection's authentication
	/// waits for a control stream (which the tests' clients never open, so
	/// it ends only when the client leaves), and its outcome goes to the
	/// returned channel.
	fn serve(gate: &Arc<Gate>, endpoint: noq::Endpoint) -> mpsc::UnboundedReceiver<Outcome> {
		let (tx, rx) = mpsc::unbounded_channel();
		let gate = Arc::clone(gate);
		tokio::spawn(async move {
			gate
				.accept_direct(&endpoint, |arriving| {
					let arrived = Instant::now();
					let (gate, tx) = (Arc::clone(&gate), tx.clone());
					tokio::spawn(async move {
						let auth =
							|conn: Conn, _: PeerAddr| async move { conn.accept_bi().await.map(drop) };
						let outcome = gate.preauth(arriving, auth).await;
						let how = match outcome {
							Ok(_) => "admitted",
							Err(PreAuthError::Refused) => "refused",
							Err(PreAuthError::Handshake { .. }) => "handshake",
							Err(PreAuthError::Blocked { .. }) => "blocked",
							Err(PreAuthError::Auth(_)) => "auth",
							Err(PreAuthError::TimedOut { .. }) => "timed out",
						};
						let _ = tx.send(Outcome { took: arrived.elapsed(), how });
					});
				})
				.await;
		});
		rx
	}

	#[tokio::test]
	async fn the_65th_concurrent_unauthenticated_connection_is_refused() {
		let (server, client, config) = endpoints();
		let addr = server.local_addr().expect("addr");
		// No slot frees by the deadline while the test runs.
		let bounds = GateOpts { pre_auth: Duration::from_secs(300), ..GateOpts::default() };
		let gate = Gate::new(bounds);
		let mut outcomes = serve(&gate, server);
		let max = GateOpts::default().max_pending;
		let mut held = Vec::new();
		for _ in 0..max {
			match dial(&client, &config, addr).await {
				Ok(conn) => held.push(conn),
				Err(error) => panic!("connection {} has no slot: {error}", held.len() + 1),
			}
		}
		let index = held.len() + 1;
		match dial(&client, &config, addr).await {
			Ok(_) => panic!("connection {index} got a slot"),
			Err(error) => assert!(refused(&error), "{error}"),
		}
		let outcome = outcomes.recv().await.expect("an outcome");
		assert_eq!(outcome.how, "refused");
		println!("MEASURE gate.pending_admitted={max} gate.refused_index={index}");
		assert_eq!((max, index), (64, 65));

		// One leaves: its slot frees, and the next connection gets it.
		held.pop().expect("a connection").close(0u32.into(), b"bye");
		assert_eq!(outcomes.recv().await.expect("an outcome").how, "auth");
		match dial(&client, &config, addr).await {
			Ok(conn) => held.push(conn),
			Err(error) => panic!("the freed slot went unused: {error}"),
		}
	}

	#[tokio::test]
	async fn a_stalled_handshake_is_closed_at_the_pre_auth_deadline() {
		let (server, client, config) = endpoints();
		let addr = server.local_addr().expect("addr");
		let deadline = GateOpts::default().pre_auth;
		let gate = Gate::new(GateOpts::default());
		let mut outcomes = serve(&gate, server);
		let start = Instant::now();
		let conn = dial(&client, &config, addr).await.expect("handshake");
		let closed = conn.closed().await;
		let seen = start.elapsed();
		let outcome = outcomes.recv().await.expect("an outcome");
		let ms = |d: Duration| d.as_secs_f64() * 1000.0;
		println!(
			"MEASURE gate.preauth_close_ms={:.1} gate.preauth_close_client_ms={:.1}",
			ms(outcome.took),
			ms(seen)
		);
		assert_eq!(outcome.how, "timed out");
		let noq::ConnectionError::ApplicationClosed(close) = &closed else {
			panic!("not closed by the server: {closed}");
		};
		assert_eq!(
			(close.error_code, &close.reason[..]),
			(noq::VarInt::from_u32(1), &b"too slow"[..])
		);
		let bound = Duration::from_millis(100);
		assert!(outcome.took.abs_diff(deadline) <= bound, "server closed after {:?}", outcome.took);
		assert!(seen.abs_diff(deadline) <= bound, "client saw the close after {seen:?}");
	}

	#[tokio::test]
	async fn timed_out_handshakes_count_until_their_address_is_refused_before_the_handshake() {
		let (server, client, config) = endpoints();
		let addr = server.local_addr().expect("addr");
		let deadline = Duration::from_millis(200);
		let gate = Gate::new(GateOpts { pre_auth: deadline, ..GateOpts::default() });
		let mut outcomes = serve(&gate, server);
		for _ in 0..limit::MAX_FAILURES {
			let conn = dial(&client, &config, addr).await.expect("handshake");
			let closed = conn.closed().await;
			let slow = matches!(
				&closed,
				noq::ConnectionError::ApplicationClosed(c) if c.reason[..] == b"too slow"[..]
			);
			assert!(slow, "{closed}");
			let outcome = outcomes.recv().await.expect("an outcome");
			let ms = outcome.took.as_secs_f64() * 1000.0;
			println!("MEASURE gate.short_preauth_close_ms={ms:.1}");
			assert_eq!(outcome.how, "timed out");
			assert!(outcome.took >= deadline, "closed early, after {:?}", outcome.took);
		}
		match dial(&client, &config, addr).await {
			Ok(_) => panic!("a blocked address got a handshake"),
			Err(error) => assert!(refused(&error), "{error}"),
		}
		// Refused by the accept loop: no pre-authentication began for it.
		assert!(outcomes.try_recv().is_err(), "the accept loop let it through");
	}
}
