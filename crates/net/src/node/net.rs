//! A node: [`Net::bind`] binds its direct endpoint (and its iroh one)
//! behind one pre-authentication gate; every connection that arrives is
//! proven (its peer's key), admitted ([`Admission`], the failure limiter)
//! and handed to the listener of its protocol.

use std::{
	io,
	net::{IpAddr, Ipv4Addr, SocketAddr},
	sync::{Arc, Weak},
	time::Duration,
};

use iroh::{EndpointAddr, address_lookup::memory::MemoryLookup};
use parking_lot::Mutex;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
	sync::{broadcast, watch},
	task::AbortHandle,
};

use super::{
	DEFAULT_MESH_PORT, ListenError, PeerConn,
	claim::Claims,
	close,
	link::Hub,
	pool::{self, Pool},
};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use crate::Network;
use crate::{
	Admission, Admit, Conn, ConnInfo, Interfaces, NodeId, NodeKey, PeerBook, PeerEvent, PeerInfo,
	Way,
	gate::{self, Arriving, Gate, GateOpts, PeerAddr, PreAuthError},
	limit::Source,
	overlay::{self, Infra},
	tls::{self, ClientAuth, TlsOpts},
};

/// The send and receive buffers a node asks for on its UDP socket: a
/// stream at gigabit rates outruns the defaults (on macOS 64 KiB to send,
/// so sends stall on a full buffer, and 768 KiB to receive, so bursts are
/// dropped). The kernel caps what it grants (`kern.ipc.maxsockbuf`, 8 MiB
/// on macOS; `net.core.rmem_max`/`wmem_max` on Linux).
const SOCKET_BUFFER: usize = 4 << 20;

/// The node's TLS and QUIC settings for the connections it accepts
/// ([`tls::server_config`]), without keep-alives of its own.
///
/// The dialer keeps a connection alive (its pings every
/// [`tls::KEEP_ALIVE`]) and hears the ACKs; the accepting side hears the
/// pings. Pings of the accepting side's own would only double an idle
/// connection's packets and wakeups.
///
/// # Errors
/// When rustls refuses the key or the settings.
fn server_config(key: &NodeKey, opts: &TlsOpts) -> io::Result<noq::ServerConfig> {
	let mut server = tls::server_config(key, opts)?;
	let mut transport = tls::transport(opts.idle, opts.bidi, opts.uni, opts.max_udp_payload);
	transport.keep_alive_interval(None);
	tls::for_nodes(&mut transport);
	server.transport_config(Arc::new(transport));
	Ok(server)
}

/// The node's direct endpoint, serving `server`: on `direct`, else on
/// [`DEFAULT_MESH_PORT`] of every address (IPv6 dual-stack, IPv4 when
/// that fails), its socket buffers raised to [`SOCKET_BUFFER`] and its
/// datagrams allowed up to [`tls::JUMBO_UDP_PAYLOAD`] (a bound that keeps
/// noq's GSO batches within one UDP send).
///
/// # Errors
/// The address cannot be bound (in use, not this host's), or no tokio
/// runtime runs the call.
fn bind_endpoint(
	server: noq::ServerConfig,
	direct: Option<SocketAddr>,
) -> io::Result<noq::Endpoint> {
	let socket = match direct {
		Some(addr) => udp_socket(addr)?,
		None => udp_socket(SocketAddr::from(([0u16; 8], DEFAULT_MESH_PORT)))
			.or_else(|_| udp_socket(SocketAddr::from(([0u8; 4], DEFAULT_MESH_PORT))))?,
	};
	let mut config = noq::EndpointConfig::default();
	config
		.max_udp_payload_size(tls::JUMBO_UDP_PAYLOAD)
		.map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
	noq::Endpoint::new(config, Some(server), socket, Arc::new(noq::TokioRuntime))
}

/// A UDP socket bound to `addr` (an IPv6 one dual-stack), with
/// [`SOCKET_BUFFER`]s where the kernel grants them (a smaller grant is
/// not an error: the socket works, slower).
fn udp_socket(addr: SocketAddr) -> io::Result<std::net::UdpSocket> {
	let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
	if addr.is_ipv6()
		&& let Err(error) = socket.set_only_v6(false)
	{
		tracing::debug!(%error, "the node's socket is IPv6 only");
	}
	if let Err(error) = socket.set_send_buffer_size(SOCKET_BUFFER) {
		tracing::debug!(%error, "the node's socket keeps its default send buffer");
	}
	if let Err(error) = socket.set_recv_buffer_size(SOCKET_BUFFER) {
		tracing::debug!(%error, "the node's socket keeps its default receive buffer");
	}
	socket.bind(&addr.into())?;
	Ok(socket.into())
}

/// How a node binds and behaves: its key, its endpoints, the protocols it
/// declares, the seams it consults and its timeouts. [`NetConfig::new`]
/// fills in the defaults.
pub struct NetConfig {
	/// The node's key: its id, its iroh identity and the certificate its
	/// direct connections present (both ways).
	pub key:             NodeKey,
	/// The iroh relay and pkarr server ([`Infra::stencil`] by default).
	pub infra:           Infra,
	/// The direct endpoint's address. `None`: every address on
	/// [`DEFAULT_MESH_PORT`] (IPv6 dual-stack, else IPv4); tests bind
	/// `127.0.0.1:0`.
	pub direct:          Option<SocketAddr>,
	/// Whether the node binds an iroh endpoint too (reached by id,
	/// hole-punched or relayed). Default `true`.
	pub iroh:            bool,
	/// The protocols (ALPNs) TLS offers on both endpoints, fixed at bind
	/// (beyond [`Net::declare`]): every protocol a role of the node may
	/// ever serve. Declared is not served: a protocol no listener claims is
	/// refused [`close::NOT_SERVING`].
	pub alpns:           Vec<&'static [u8]>,
	/// Whether 0-RTT is accepted, for every protocol of the endpoint (TLS
	/// configures it per endpoint): only when each one's handlers are
	/// replay-safe. Default `false`.
	pub early_data:      bool,
	/// How many admitted connections a listener may hold before it takes
	/// them; one more is refused [`close::BUSY`]. Default 128.
	pub listen_backlog:  usize,
	/// Where to dial a node.
	pub peer_book:       Arc<dyn PeerBook>,
	/// Who may connect, per protocol.
	pub admission:       Arc<dyn Admission>,
	/// The pre-authentication gate's bounds ([`GateOpts::default`]).
	pub gate:            GateOpts,
	/// How long a silent connection lives (and an iroh one at least its
	/// relay path's 30 s). Default 30 s.
	pub idle:            Duration,
	/// How long a pooled connection no link keeps up may go unused before
	/// it is closed. Default 60 s.
	pub pool_idle_close: Duration,
}

impl NetConfig {
	/// The defaults for everything but the key, the protocols and the seams:
	/// Stencil's relay and pkarr server, every address on
	/// [`DEFAULT_MESH_PORT`], iroh on, no 0-RTT, a backlog of 128, the
	/// default gate, a 30 s idle timeout and a 60 s pool idle close.
	pub fn new(
		key: NodeKey,
		alpns: Vec<&'static [u8]>,
		peer_book: Arc<dyn PeerBook>,
		admission: Arc<dyn Admission>,
	) -> Self {
		Self {
			key,
			infra: Infra::stencil(),
			direct: None,
			iroh: true,
			alpns,
			early_data: false,
			listen_backlog: 128,
			peer_book,
			admission,
			gate: GateOpts::default(),
			idle: Duration::from_secs(30),
			pool_idle_close: Duration::from_secs(60),
		}
	}
}

/// A mesh node: its endpoints, the protocols it serves ([`Net::listen`])
/// and its connections to peers ([`Net::connect`], [`Net::maintain`]).
///
/// Made once by the embedding daemon ([`Net::bind`]) and cloned to whoever
/// dials or serves (clones share the node). It stores no membership: its
/// [`PeerBook`] says where peers are, its [`Admission`] who may connect.
/// Every connection it hands out names a peer the TLS handshake proved:
/// an iroh endpoint id, or on a direct path the key of the certificate
/// the peer presented (a direct client without one is refused).
///
/// The last clone dropped closes the endpoints; [`Net::shutdown`] says
/// goodbye first.
#[derive(Clone)]
pub struct Net(pub(super) Arc<Inner>);

/// A node's state, shared by its clones and tasks.
pub(super) struct Inner {
	/// The node's key.
	pub(super) key:       NodeKey,
	/// Its id.
	id:                   NodeId,
	/// The TLS settings it serves with (no streams before admission; a
	/// client certificate asked for).
	pub(super) tls:       TlsOpts,
	/// Its relay and pkarr server.
	pub(super) infra:     Infra,
	/// [`NetConfig::idle`].
	pub(super) idle:      Duration,
	/// [`NetConfig::listen_backlog`].
	pub(super) backlog:   usize,
	/// Where to dial a node.
	pub(super) peer_book: Arc<dyn PeerBook>,
	/// Who may connect.
	admission:            Arc<dyn Admission>,
	/// The direct endpoint, which also dials.
	pub(super) endpoint:  noq::Endpoint,
	/// The iroh endpoint, when the node uses iroh.
	pub(super) iroh:      Option<iroh::Endpoint>,
	/// The iroh endpoint's addresses learned from hints.
	lookup:               Option<MemoryLookup>,
	/// The gate in front of both endpoints.
	gate:                 Arc<Gate>,
	/// The declared protocols and their claims.
	pub(super) claims:    Arc<Mutex<Claims>>,
	/// The dialed connections.
	pub(super) pool:      Mutex<Pool>,
	/// The events and the watched connections.
	pub(super) hub:       Arc<Hub>,
	/// Whether the node shut down (links stop on it).
	pub(super) stopped:   watch::Sender<bool>,
	/// The accept loops and the pool's sweeper.
	tasks:                Mutex<Vec<AbortHandle>>,
}

/// Why an arriving connection was turned away (it is closed): for the
/// log.
#[derive(Clone, Copy, Debug, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub(super) enum Turned {
	/// A direct client without a certificate: no node.
	NoCertificate,
	/// The limiter blocks the node.
	Blocked,
	/// [`Admission`] refused it.
	Refused,
	/// Nothing serves its protocol now.
	NotServing,
	/// Its protocol's listener has a full backlog.
	Busy,
}

impl Net {
	/// Binds the node as `cfg` says: the direct endpoint (TLS offering
	/// `cfg.alpns`, asking for client certificates), the iroh endpoint with
	/// the node's key when `cfg.iroh`, and the gate in front of both. It
	/// serves at once; no protocol is served until [`Net::listen`] claims
	/// it. Runs on the current tokio runtime, which must outlive the node.
	///
	/// # Errors
	/// When the address cannot be bound or the key makes no TLS
	/// configuration.
	pub async fn bind(cfg: NetConfig) -> io::Result<Self> {
		let tls = TlsOpts {
			alpns:           cfg.alpns.clone(),
			idle:            cfg.idle,
			bidi:            0,
			uni:             0,
			early_data:      cfg.early_data,
			client_auth:     ClientAuth::Optional,
			max_udp_payload: tls::JUMBO_UDP_PAYLOAD,
		};
		let server = server_config(&cfg.key, &tls)?;
		let endpoint = bind_endpoint(server, cfg.direct)?;
		let (iroh, lookup) = if cfg.iroh {
			let iroh = overlay::server(&cfg.key, &cfg.infra, &tls)
				.await
				.map_err(io::Error::other)?;
			let lookup = MemoryLookup::new();
			iroh
				.address_lookup()
				.map_err(|error| io::Error::other(error.to_string()))?
				.add(lookup.clone());
			(Some(iroh), Some(lookup))
		} else {
			(None, None)
		};
		let inner = Arc::new(Inner {
			id: cfg.key.id(),
			key: cfg.key,
			tls,
			infra: cfg.infra,
			idle: cfg.idle,
			backlog: cfg.listen_backlog,
			peer_book: cfg.peer_book,
			admission: cfg.admission,
			endpoint,
			iroh,
			lookup,
			gate: Gate::new(cfg.gate),
			claims: Arc::new(Mutex::new(Claims::new(cfg.alpns))),
			pool: Mutex::default(),
			hub: Hub::new(),
			stopped: watch::channel(false).0,
			tasks: Mutex::default(),
		});
		inner.start(cfg.pool_idle_close);
		Ok(Self(inner))
	}

	/// The node's id.
	pub fn id(&self) -> NodeId {
		self.0.id
	}

	/// The direct endpoint's bound address (a test's or a mesh's way to the
	/// node).
	///
	/// # Errors
	/// When the socket cannot say.
	pub fn local_addr(&self) -> io::Result<SocketAddr> {
		self.0.endpoint.local_addr()
	}

	/// Declares `alpn` after bind, on both endpoints, so that it may be
	/// claimed: TLS offers it to connections from now on. Optional: the
	/// protocols declared at bind are what peers rely on.
	///
	/// # Errors
	/// [`ListenError::Closed`] once the node shut down;
	/// [`ListenError::NotDeclared`] when no TLS configuration could be made
	/// with it (logged; it stays undeclared).
	pub fn declare(&self, alpn: &'static [u8]) -> Result<(), ListenError> {
		let inner = &self.0;
		let mut claims = inner.claims.lock();
		if claims.closed {
			return Err(ListenError::Closed);
		}
		if claims.declared(alpn).is_some() {
			return Ok(());
		}
		let mut alpns = claims.declared.clone();
		alpns.push(alpn);
		let opts = inner.opts(alpns);
		let server = match server_config(&inner.key, &opts) {
			Ok(server) => server,
			Err(error) => {
				tracing::error!(error = %error, "cannot declare a protocol");
				return Err(ListenError::NotDeclared);
			},
		};
		inner.endpoint.set_server_config(Some(server));
		if let Some(iroh) = &inner.iroh {
			iroh.set_alpns(opts.alpns.iter().map(|alpn| alpn.to_vec()).collect());
		}
		claims.declared = opts.alpns;
		Ok(())
	}

	/// A receiver of the node's [`PeerEvent`]s from now on (see there for
	/// delivery).
	pub fn events(&self) -> broadcast::Receiver<PeerEvent> {
		self.0.hub.subscribe()
	}

	/// The node's own ways, to advertise (presence records, join tickets):
	/// for a direct endpoint on every address, its address on each private
	/// network (Tailscale, then Cloudflare Mesh), then every other address
	/// of an interface that is up (no loopback or link-local, IPv6 only on a
	/// dual-stack endpoint), with the bound port; for one on a single
	/// address, that one; then its iroh id and home relay when it uses iroh.
	pub fn local_ways(&self) -> Vec<Way> {
		let mut ways = Vec::new();
		if let Ok(bound) = self.0.endpoint.local_addr() {
			if bound.ip().is_unspecified() {
				for ip in host_addresses() {
					let way = Way::from(SocketAddr::new(ip, bound.port()));
					if (bound.is_ipv6() || ip.is_ipv4()) && !ways.contains(&way) {
						ways.push(way);
					}
				}
			} else {
				ways.push(Way::from(bound));
			}
		}
		if let Some(iroh) = &self.0.iroh {
			let relay = iroh.addr().relay_urls().next().cloned();
			ways.push(Way::Iroh { id: self.0.id, relay });
		}
		ways
	}

	/// `node` is at `addr`: the next dial to it tries `addr` first, and the
	/// iroh endpoint dials its id there too.
	pub fn add_hint(&self, node: NodeId, addr: SocketAddr) {
		if let (Some(lookup), Ok(id)) = (&self.0.lookup, node.to_endpoint_id()) {
			lookup.add_endpoint_info(EndpointAddr::new(id).with_ip_addr(addr));
		}
		self.0.pool.lock().hint(node, Way::from(addr));
	}

	/// Every live connection the node handed out (dialed, or taken by a
	/// listener), with its peer, protocol and RTT: for status and `doctor`,
	/// and for an event receiver that lagged to resync.
	pub fn connections(&self) -> Vec<ConnInfo> {
		self.0.hub.connections()
	}

	/// Shuts the node down: every claim ends (pending accepts return
	/// `None`, later [`Net::listen`] calls [`ListenError::Closed`]), links
	/// stop, every connection is closed [`close::RESTARTING`] (peers
	/// reconnect once the node is back) and the endpoints close, waiting up
	/// to [`gate::STOP_GRACE`] for the closes to go out. Later dials fail
	/// with [`NetError::Closed`](super::NetError::Closed).
	pub async fn shutdown(&self) {
		let inner = &self.0;
		inner.stopped.send_replace(true);
		{
			let untaken = inner.claims.lock().close_all();
			let pooled = inner.pool.lock().drain();
			for conn in untaken.iter().chain(&pooled) {
				conn.close(close::RESTARTING, b"restarting");
			}
		}
		inner.hub.close_all(close::RESTARTING, b"restarting");
		inner
			.gate
			.stop(&inner.endpoint, inner.iroh.as_ref(), gate::STOP_GRACE)
			.await;
		let tasks = std::mem::take(&mut *inner.tasks.lock());
		for task in tasks {
			task.abort();
		}
	}
}

impl Inner {
	/// Starts the accept loops and the pool's sweeper (closing connections
	/// idle for `pool_idle_close`); they end with the node.
	fn start(self: &Arc<Self>, pool_idle_close: Duration) {
		let mut tasks = Vec::new();
		let (gate, endpoint) = (Arc::clone(&self.gate), self.endpoint.clone());
		let arrive = arrivals(Arc::downgrade(self));
		let direct = tokio::spawn(async move { gate.accept_direct(&endpoint, arrive).await });
		tasks.push(direct.abort_handle());
		if let Some(iroh) = self.iroh.clone() {
			let (gate, arrive) = (Arc::clone(&self.gate), arrivals(Arc::downgrade(self)));
			let overlay = tokio::spawn(async move { gate.accept_iroh(&iroh, arrive).await });
			tasks.push(overlay.abort_handle());
		}
		let sweeper = tokio::spawn(pool::sweep(Arc::downgrade(self), pool_idle_close));
		tasks.push(sweeper.abort_handle());
		tasks.push(self.hub.start());
		*self.tasks.lock() = tasks;
	}

	/// The admission of `conn`, past its handshake from `from` (inside the
	/// gate's pre-authentication deadline): the peer's node from its key (a
	/// direct client without a certificate is denied, counted against its
	/// address), the limiter by node, [`Admission`], then the claim of the
	/// protocol. Refusals count against the node; a delivery forgets its
	/// failures; nothing serving the protocol, or a full backlog, counts
	/// neither way.
	fn admit(&self, conn: Conn, from: &PeerAddr) -> Result<(), Turned> {
		let Some(node) = conn.peer_node() else {
			conn.close(close::DENIED, b"denied");
			self.gate.failed(from);
			return Err(Turned::NoCertificate);
		};
		let source = Source::Endpoint(node.0);
		if self.gate.blocked_source(source) {
			conn.close(close::DENIED, b"denied");
			return Err(Turned::Blocked);
		}
		let negotiated = conn.alpn().unwrap_or_default();
		let peer = accepted(node, &conn, from);
		if self.admission.admit(&peer, &negotiated) == Admit::Refuse {
			conn.close(close::DENIED, b"denied");
			self.gate.fail_source(source);
			return Err(Turned::Refused);
		}
		let claims = self.claims.lock();
		let Some(alpn) = claims.declared(&negotiated) else {
			conn.close(close::NOT_SERVING, b"not serving");
			return Err(Turned::NotServing);
		};
		claims.deliver(PeerConn { conn, peer: Arc::new(peer), alpn })?;
		drop(claims);
		self.gate.succeed_source(source);
		Ok(())
	}
}

impl Drop for Inner {
	fn drop(&mut self) {
		for task in self.tasks.get_mut().drain(..) {
			task.abort();
		}
		let untaken = self.claims.lock().close_all();
		for conn in untaken {
			conn.close(close::RESTARTING, b"restarting");
		}
		self.endpoint.close(close::RESTARTING.into(), b"restarting");
	}
}

/// What an accept loop does with each arriving connection: takes it
/// through [`arrive`] on a task of its own, while the node lives.
fn arrivals(node: Weak<Inner>) -> impl Fn(Arriving) + Send + 'static {
	move |arriving| match node.upgrade() {
		Some(inner) => {
			tokio::spawn(arrive(inner, arriving));
		},
		None => arriving.refuse(),
	}
}

/// Takes `arriving` through the gate's pre-authentication and the node's
/// admission ([`Inner::admit`]).
async fn arrive(inner: Arc<Inner>, arriving: Arriving) {
	let node = &*inner;
	let admitted = node
		.gate
		.preauth(arriving, move |conn, from| async move { node.admit(conn, &from) })
		.await;
	match admitted {
		Ok(_) => {},
		Err(PreAuthError::Auth(turned)) => {
			tracing::debug!(why = <&str>::from(turned), "node connection turned away");
		},
		Err(PreAuthError::Handshake { peer, error }) => {
			tracing::debug!(peer = %peer, error = %error, "node handshake failed");
		},
		Err(_) => tracing::debug!("node connection refused before admission"),
	}
}

/// Who `conn`, accepted from `from`, is: `node`, reached back over the
/// address it came from (direct, with the private network this host's
/// address it reached is on) or by its id (iroh).
fn accepted(node: NodeId, conn: &Conn, from: &PeerAddr) -> PeerInfo {
	let (way, network) = match (conn, from) {
		(Conn::Direct(_), &PeerAddr::Ip { remote, local }) => {
			let network = local
				.filter(|ip| !ip.is_loopback())
				.and_then(|ip| Interfaces::current().carrying(ip));
			(Way::from(remote), network)
		},
		_ => (Way::Iroh { id: node, relay: None }, None),
	};
	PeerInfo { node, way, path: conn.path(), addr: conn.remote_addr(), network }
}

/// This host's addresses to advertise, private networks' first: up,
/// neither loopback nor link-local, canonical.
fn host_addresses() -> Vec<IpAddr> {
	let mut ips = Vec::new();
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
	{
		let interfaces = Interfaces::current();
		for network in Network::ALL {
			ips.extend(interfaces.addresses(network));
		}
	}
	let listed = stencil_sys::net::addresses().unwrap_or_default();
	ips.extend(
		listed
			.into_iter()
			.filter(|address| address.up)
			.map(|address| address.ip.to_canonical()),
	);
	ips.retain(|ip| {
		!ip.is_loopback()
			&& match ip {
				IpAddr::V4(v4) => !v4.is_link_local() && *v4 != Ipv4Addr::UNSPECIFIED,
				IpAddr::V6(v6) => !v6.is_unicast_link_local() && !v6.is_unspecified(),
			}
	});
	ips
}
