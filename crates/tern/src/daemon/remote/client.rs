//! A window's link to a remote session daemon: connect (directly, or over
//! iroh to an endpoint id), authenticate, then pump the daemon protocol
//! over QUIC on a thread of its own, reconnecting with backoff when the
//! network goes (or the service restarts) and resyncing from fresh
//! snapshots.

use std::{
	fmt, io,
	net::SocketAddr,
	path::PathBuf,
	sync::{
		Arc, Weak,
		atomic::{AtomicU64, Ordering},
	},
	time::Duration,
};

use bytes::Bytes;
use kanal::Sender;
use noq::{RecvStream, SendStream};
use parking_lot::Mutex;
use tokio::sync::mpsc;

use super::{
	HostSpec, agent,
	auth::{self, Credential, KeySource},
	conn::Conn,
	known::KnownHosts,
	overlay,
	proto::{self, ClientMsg, ServerMsg},
	spec, ssh_config, tailscale, tls,
};
use crate::daemon::{
	client::{Client, LinkState, Shared, Transport, Update, Welcome},
	identity::Identity,
	wire::{self, ClientKind, DecodeError, Reply, Request},
};

/// How a client proves who it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Auth {
	/// Tailscale when the host is on the tailnet, and SSH keys from
	/// `ssh-agent` (`ssh_config`'s `IdentityAgent` for the host, else
	/// `$SSH_AUTH_SOCK`), its `IdentityFile`s and
	/// `~/.ssh/id_{ed25519,ecdsa,rsa}`.
	Auto,
	/// Only keys `ssh-agent` holds.
	Agent,
	/// Only this unencrypted private key file.
	KeyFile(PathBuf),
	/// Only the Tailscale identity.
	Tailscale,
}

/// How to connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
	/// How to authenticate.
	pub auth:        Auth,
	/// Where pinned host keys live.
	pub known_hosts: PathBuf,
	/// How long connecting may take, and how long a silent connection is
	/// given before it counts as lost.
	pub timeout:     Duration,
	/// The window key the window attaches as (empty: the first window):
	/// the host keeps a structure per window key.
	pub window:      String,
}

impl Default for Options {
	fn default() -> Self {
		Self {
			auth:        Auth::Auto,
			known_hosts: KnownHosts::default_path().unwrap_or_else(|| PathBuf::from("known_hosts")),
			timeout:     Duration::from_secs(10),
			window:      String::new(),
		}
	}
}

/// Why connecting failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectError {
	/// First contact: the host's key is not pinned. Show the fingerprint,
	/// [`trust`] it if the user agrees, and connect again.
	UnknownHost {
		/// The key the host presented.
		fingerprint: String,
	},
	/// The host presented another key than the pinned one: possibly an
	/// attack. Never retried.
	HostKeyMismatch {
		/// The pinned fingerprint.
		expected: String,
		/// The presented one.
		got:      String,
	},
	/// The host refused: no key or identity the policy lets act as the
	/// user, or the session could not start.
	Denied(String),
	/// Nothing to authenticate with (no agent keys, no key files, not on
	/// the tailnet; hosts reached by endpoint id take only SSH keys).
	NoCredentials(String),
	/// The host did not answer (name, network, timeout).
	Unreachable(String),
	/// The host answered with something unexpected.
	Protocol(String),
}

impl fmt::Display for ConnectError {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::UnknownHost { fingerprint } => {
				write!(f, "This host is not known yet; its key is {fingerprint}")
			},
			Self::HostKeyMismatch { expected, got } => write!(
				f,
				"The host's key changed: it presented {got}, but {expected} is pinned. Someone may be \
				 intercepting the connection. If the host's key was replaced on purpose, pin the new \
				 one with `tern remote trust`"
			),
			Self::Denied(reason) => write!(f, "The host refused: {reason}"),
			Self::NoCredentials(why) => write!(f, "Nothing to log in with: {why}"),
			Self::Unreachable(why) => write!(f, "The host did not answer: {why}"),
			Self::Protocol(why) => write!(f, "The host answered unexpectedly: {why}"),
		}
	}
}

impl std::error::Error for ConnectError {}

impl ConnectError {
	/// Whether retrying cannot help (the user must act). A host closing
	/// the connection — a service restarting, say — is not such a case.
	pub const fn fatal(&self) -> bool {
		matches!(
			self,
			Self::UnknownHost { .. }
				| Self::HostKeyMismatch { .. }
				| Self::Denied(_)
				| Self::NoCredentials(_)
		)
	}
}

/// Pins `fingerprint` for `spec`'s host in the default `known_hosts`
/// (after the user accepted [`ConnectError::UnknownHost`]).
///
/// # Errors
/// When there is no config directory, the fingerprint is malformed or the
/// file cannot be written.
pub fn trust(spec: &HostSpec, fingerprint: &str) -> io::Result<()> {
	let path = KnownHosts::default_path().ok_or_else(|| io::Error::other("no config directory"))?;
	KnownHosts::at(path).trust(&spec.authority(), fingerprint)
}

/// Connects to `spec` with [`Options::default`].
///
/// # Errors
/// See [`ConnectError`].
pub fn connect(spec: &HostSpec) -> Result<(Client, Welcome), ConnectError> {
	connect_with(spec, &Options::default())
}

/// Connects to `spec`: checks the pin, authenticates, shakes hands.
///
/// Every pane's screen has arrived when this returns. Blocks (call it off
/// the UI thread); the link then lives on a thread of its own until every
/// clone of the [`Client`] is gone or detached.
///
/// # Errors
/// See [`ConnectError`].
pub fn connect_with(spec: &HostSpec, options: &Options) -> Result<(Client, Welcome), ConnectError> {
	let known = KnownHosts::at(&options.known_hosts);
	let pinned = known.pinned(&spec.authority());
	// A host reached by name whose key is an endpoint id already known
	// (the id is the key) needs no confirmation.
	let vouched: Vec<String> = if pinned.is_none() && spec.endpoint_id().is_none() {
		known
			.entries()
			.iter()
			.filter_map(|(authority, _)| spec::endpoint_id(authority))
			.map(|id| tls::endpoint_fingerprint(&id))
			.collect()
	} else {
		Vec::new()
	};
	let (tx, rx) = mpsc::unbounded_channel();
	let rtt = Arc::new(AtomicU64::new(0));
	let shared = Arc::new(Shared::new(Box::new(Remote { tx, rtt: Arc::clone(&rtt) })));
	let seen = Arc::new(Mutex::new(None));
	let link = Link {
		spec: spec.clone(),
		options: options.clone(),
		pinned: pinned.clone(),
		vouched,
		seen: Arc::clone(&seen),
		rtt,
	};
	let (first_tx, first_rx) = kanal::bounded(1);
	let weak = Arc::downgrade(&shared);
	std::thread::Builder::new()
		.name(format!("tern-remote-{}", spec.name()))
		.spawn(move || {
			let runtime = match tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
			{
				Ok(runtime) => runtime,
				Err(error) => {
					let _ = first_tx.send(Err(ConnectError::Unreachable(error.to_string())));
					return;
				},
			};
			runtime.block_on(link.run(weak, rx, first_tx));
		})
		.map_err(|e| ConnectError::Unreachable(e.to_string()))?;
	match first_rx.recv() {
		Ok(Ok(welcome)) => {
			remember(spec, &known, pinned.as_deref(), seen.lock().clone());
			Ok((Client::from_shared(shared), welcome))
		},
		Ok(Err(error)) => Err(error),
		Err(_) => Err(ConnectError::Unreachable(String::from("the connection thread stopped"))),
	}
}

/// Pins what a first connection to `spec` proved, unless `pinned` already
/// says so: an endpoint id's key (the id is the key, so the host is trusted
/// when later reached by name too), or the key a host reached by name
/// presented (`seen`), which an endpoint id vouched for.
fn remember(spec: &HostSpec, known: &KnownHosts, pinned: Option<&str>, seen: Option<String>) {
	let proven = spec
		.endpoint_id()
		.map(|id| tls::endpoint_fingerprint(&id))
		.or(seen);
	if let Some(fingerprint) = proven
		&& pinned != Some(fingerprint.as_str())
		&& let Err(error) = known.trust(&spec.authority(), &fingerprint)
	{
		tracing::warn!(error = %error, "cannot pin remote host key");
	}
}

/// What the client asks of the link.
enum Outgoing {
	/// An encoded daemon request.
	Frame(Vec<u8>),
	/// Disconnect for good.
	Close,
}

/// The [`Transport`] of a remote client: requests queue for the link's
/// thread (and wait out outages there).
struct Remote {
	/// To the link.
	tx:  mpsc::UnboundedSender<Outgoing>,
	/// Smoothed RTT in microseconds (0: unknown).
	rtt: Arc<AtomicU64>,
}

impl Transport for Remote {
	fn send(&self, request: &Request) {
		let _ = self.tx.send(Outgoing::Frame(request.encode()));
	}

	fn close(&self) {
		let _ = self.tx.send(Outgoing::Close);
	}

	fn rtt(&self) -> Option<Duration> {
		match self.rtt.load(Ordering::Relaxed) {
			0 => None,
			micros => Some(Duration::from_micros(micros)),
		}
	}
}

/// A live, authenticated connection.
struct Session {
	/// The QUIC connection.
	conn:    Conn,
	/// The control stream's sending half.
	control: SendStream,
	/// Replies from the control and pane streams, in stream order.
	replies: mpsc::UnboundedReceiver<Reply>,
}

/// The link: connects and reconnects.
struct Link {
	/// Where.
	spec:    HostSpec,
	/// How.
	options: Options,
	/// The pinned host key, if any.
	pinned:  Option<String>,
	/// Keys trusted without asking when nothing is pinned: those of the
	/// endpoint ids in `known_hosts`.
	vouched: Vec<String>,
	/// The key the host presented in the current attempt.
	seen:    Arc<Mutex<Option<String>>>,
	/// Where the smoothed RTT goes.
	rtt:     Arc<AtomicU64>,
}

/// How a link reaches its host.
enum Dialer {
	/// Straight to its address: an endpoint of the link's own, and one
	/// configuration for every attempt (it keeps the session tickets that
	/// make reconnects quick).
	Direct {
		/// The endpoint.
		endpoint: noq::Endpoint,
		/// The TLS and transport settings.
		config:   noq::ClientConfig,
	},
	/// Over iroh, through the process's shared endpoint.
	Iroh {
		/// The endpoint.
		client: overlay::Client,
		/// The host's endpoint id.
		id:     iroh::EndpointId,
	},
}

/// Backoff before reconnect attempt `attempt` (from 1): 250 ms doubling to
/// 8 s, less up to a fifth at random so windows do not stampede.
fn backoff(attempt: u32) -> Duration {
	let base = Duration::from_millis(250)
		.saturating_mul(1 << attempt.saturating_sub(1).min(5))
		.min(Duration::from_secs(8));
	let mut jitter = [0u8; 1];
	let _ = getrandom::fill(&mut jitter);
	base.saturating_sub(base / 5 * u32::from(jitter[0]) / 255)
}

impl Link {
	/// Connects, reports the first handshake on `first`, then pumps and
	/// reconnects until the client is gone, detaches or the host refuses.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_client")]
	async fn run(
		self,
		shared: Weak<Shared>,
		mut requests: mpsc::UnboundedReceiver<Outgoing>,
		first: Sender<Result<Welcome, ConnectError>>,
	) {
		let dialer = match self.dialer().await {
			Ok(dialer) => dialer,
			Err(error) => {
				let _ = first.send(Err(error));
				return;
			},
		};
		let mut session = match self.establish(&dialer, &shared).await {
			Ok((session, welcome)) => {
				let _ = first.send(Ok(welcome));
				tracing::info!("remote client connected");
				session
			},
			Err(error) => {
				let _ = first.send(Err(error));
				return;
			},
		};
		loop {
			let lost = match self.pump(&mut session, &shared, &mut requests).await {
				Pumped::Lost(why) => {
					tracing::warn!("remote connection lost");
					why
				},
				Pumped::Done => {
					tracing::info!("remote client disconnected");
					session.conn.close(0, b"bye");
					// The shared iroh endpoint sends the close on its own.
					if let Dialer::Direct { endpoint, .. } = &dialer {
						endpoint.wait_idle().await;
					}
					return;
				},
			};
			let Some(state) = shared.upgrade() else {
				return;
			};
			state.end_pending("the connection dropped");
			drop(state);
			match self.reconnect(&dialer, &shared, &requests, lost).await {
				Some(next) => session = next,
				None => return,
			}
		}
	}

	/// How to reach the host: the process's iroh endpoint for an endpoint
	/// id, else an endpoint of the link's own for the host's address family.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_dialer")]
	async fn dialer(&self) -> Result<Dialer, ConnectError> {
		if let Some(id) = self.spec.endpoint_id() {
			tracing::debug!(kind = "iroh", "remote dialer selected");
			let id = iroh::EndpointId::from_bytes(&id)
				.map_err(|e| ConnectError::Protocol(format!("{}: {e}", self.spec.host)))?;
			let client = tokio::task::spawn_blocking(overlay::client)
				.await
				.map_err(|e| ConnectError::Unreachable(e.to_string()))?
				.map_err(|e| ConnectError::Unreachable(format!("iroh: {e}")))?;
			return Ok(Dialer::Iroh { client, id });
		}
		tracing::debug!(kind = "quic", "remote dialer selected");
		let v6 = self.spec.host.contains(':');
		let endpoint = noq::Endpoint::client(if v6 {
			SocketAddr::from(([0u16; 8], 0))
		} else {
			SocketAddr::from(([0u8; 4], 0))
		})
		.map_err(|e| ConnectError::Unreachable(e.to_string()))?;
		let trusted = self.pinned.iter().chain(&self.vouched).cloned().collect();
		let config = tls::client_config(trusted, Arc::clone(&self.seen), self.options.timeout)
			.map_err(|e| ConnectError::Protocol(e.to_string()))?;
		Ok(Dialer::Direct { endpoint, config })
	}

	/// Applies replies and sends requests until the connection drops
	/// ([`Pumped::Lost`]) or the client leaves ([`Pumped::Done`]).
	async fn pump(
		&self,
		session: &mut Session,
		shared: &Weak<Shared>,
		requests: &mut mpsc::UnboundedReceiver<Outgoing>,
	) -> Pumped {
		let mut tick = tokio::time::interval(Duration::from_secs(1));
		loop {
			tokio::select! {
				reply = session.replies.recv() => {
					let Some(reply) = reply else {
						let why = session.conn.close_reason().map_or_else(|| String::from("the connection dropped"), |e| e.to_string());
						return Pumped::Lost(why);
					};
					let Some(state) = shared.upgrade() else {
						return Pumped::Done;
					};
					state.apply(reply);
					while let Ok(more) = session.replies.try_recv() {
						state.apply(more);
					}
					state.wake();
				},
				outgoing = requests.recv() => match outgoing {
					Some(Outgoing::Frame(frame)) => {
						if let Err(error) = proto::write_frame(&mut session.control, &frame).await {
							return Pumped::Lost(error.to_string());
						}
					},
					Some(Outgoing::Close) | None => return Pumped::Done,
				},
				_ = tick.tick() => {
					if shared.strong_count() == 0 {
						return Pumped::Done;
					}
					if let Some(rtt) = session.conn.rtt() {
						let micros = u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX).max(1);
						self.rtt.store(micros, Ordering::Relaxed);
					}
				},
			}
		}
	}

	/// Tries again with backoff until it works, the host refuses for good
	/// (`None` after [`LinkState::Failed`] and [`Update::Lost`]), or the
	/// client is gone.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_reconnect")]
	async fn reconnect(
		&self,
		dialer: &Dialer,
		shared: &Weak<Shared>,
		requests: &mpsc::UnboundedReceiver<Outgoing>,
		mut error: String,
	) -> Option<Session> {
		self.rtt.store(0, Ordering::Relaxed);
		for attempt in 1.. {
			tracing::debug!(attempt, "reconnecting remote client");
			{
				let state = shared.upgrade()?;
				state.push(Update::Link(LinkState::Reconnecting { attempt, error: error.clone() }));
				state.wake();
			}
			tokio::time::sleep(backoff(attempt)).await;
			if requests.is_closed() || shared.strong_count() == 0 {
				return None;
			}
			// A fresh socket: the old one may be bound to a network that is
			// gone (iroh follows network changes by itself).
			if let Dialer::Direct { endpoint, .. } = dialer {
				let local = endpoint
					.local_addr()
					.map_or_else(|_| SocketAddr::from(([0u8; 4], 0)), |a| SocketAddr::new(a.ip(), 0));
				if let Ok(socket) = std::net::UdpSocket::bind(local) {
					let _ = endpoint.rebind(socket);
				}
			}
			match self.establish(dialer, shared).await {
				Ok((session, welcome)) => {
					let state = shared.upgrade()?;
					if let Some(layout) = welcome.layout {
						state.push(Update::Layout(layout));
					}
					if state.focused() {
						state.claim_sizes();
					}
					state.resubscribe();
					state.reopen_trees();
					#[cfg(not(target_os = "ios"))]
					state.reopen_gits();
					state.reopen_screens();
					tracing::info!("remote client reconnected");
					state.push(Update::Link(LinkState::Connected));
					state.wake();
					return Some(session);
				},
				Err(failure) if failure.fatal() => {
					let state = shared.upgrade()?;
					tracing::warn!(kind = ?std::mem::discriminant(&failure), "remote reconnect refused");
					state.push(Update::Link(LinkState::Failed(failure.to_string())));
					state.end_feed();
					state.push(Update::Lost);
					state.wake();
					return None;
				},
				Err(failure) => error = failure.to_string(),
			}
		}
		None
	}

	/// Connects and authenticates, says hello, and applies the welcome and
	/// every pane's snapshot before returning.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_establish")]
	async fn establish(
		&self,
		dialer: &Dialer,
		shared: &Weak<Shared>,
	) -> Result<(Session, Welcome), ConnectError> {
		let attempt = async {
			let addr = match dialer {
				Dialer::Direct { .. } => Some(
					tokio::net::lookup_host(self.spec.authority())
						.await
						.map_err(|e| ConnectError::Unreachable(format!("{}: {e}", self.spec.host)))?
						.next()
						.ok_or_else(|| {
							ConnectError::Unreachable(format!("{}: no address", self.spec.host))
						})?,
				),
				// Tailscale identities never reach a host over iroh.
				Dialer::Iroh { .. } if self.options.auth == Auth::Tailscale => {
					return Err(ConnectError::NoCredentials(String::from(
						"a host reached by endpoint id takes SSH keys, not Tailscale identities",
					)));
				},
				Dialer::Iroh { .. } => None,
			};
			let tailscale = matches!(self.options.auth, Auth::Auto | Auth::Tailscale)
				&& addr.is_some_and(|addr| tailscale::is_tailnet(addr.ip()));
			let credentials = self.credentials().await?;
			if credentials.is_empty() && !tailscale {
				return Err(ConnectError::NoCredentials(String::from(if addr.is_some() {
					"no SSH keys in ssh-agent or ~/.ssh, and the host is not on the tailnet"
				} else {
					"no SSH keys in ssh-agent or ~/.ssh (a host reached by endpoint id takes SSH keys \
					 only)"
				})));
			}
			*self.seen.lock() = None;
			let (conn, mut send, mut recv) = self
				.handshake(dialer, addr, tailscale, &credentials)
				.await
				.map_err(|e| self.host_error(e))?;
			authenticate(&conn, &mut send, &mut recv, &credentials).await?;
			let hello = Request::Hello {
				version:  wire::VERSION,
				identity: None,
				kind:     ClientKind::Window,
				window:   self.options.window.clone(),
				fresh:    false,
			};
			proto::write_frame(&mut send, &hello.encode())
				.await
				.map_err(|e| ConnectError::Unreachable(e.to_string()))?;
			let replies = receive(&conn, recv);
			let mut session = Session { conn, control: send, replies };
			let welcome = welcome(&mut session, shared).await?;
			Ok((session, welcome))
		};
		tokio::time::timeout(self.options.timeout, attempt)
			.await
			.unwrap_or_else(|_| Err(ConnectError::Unreachable(String::from("timed out"))))
	}

	/// The keys to offer.
	async fn credentials(&self) -> Result<Vec<Credential>, ConnectError> {
		let source = match &self.options.auth {
			Auth::Tailscale => return Ok(Vec::new()),
			Auth::Auto => KeySource::Auto,
			Auth::Agent => KeySource::Agent,
			Auth::KeyFile(path) => KeySource::File(path.clone()),
		};
		let (host, user) = (self.spec.host.clone(), self.spec.user.clone());
		tokio::task::spawn_blocking(move || {
			let ssh = ssh_config::lookup(&host, user.as_deref());
			auth::credentials(&source, agent::socket(&ssh).as_deref(), &ssh.identity_files)
		})
		.await
		.map_err(|e| ConnectError::NoCredentials(e.to_string()))?
		.map_err(|e| ConnectError::NoCredentials(e.to_string()))
	}

	/// The QUIC handshake (to `addr` directly, else over iroh) and the
	/// control stream with the hello sent (directly as 0-RTT data when a
	/// resumed session allows it). A host key that is not the pinned one
	/// becomes [`ConnectError::UnknownHost`] or
	/// [`ConnectError::HostKeyMismatch`]; over iroh the endpoint id is the
	/// key, which iroh checks.
	async fn handshake(
		&self,
		dialer: &Dialer,
		addr: Option<SocketAddr>,
		tailscale: bool,
		credentials: &[Credential],
	) -> Result<(Conn, SendStream, RecvStream), ConnectError> {
		let unreachable = |e: &dyn fmt::Display| ConnectError::Unreachable(e.to_string());
		let hello = ClientMsg::Hello {
			version: proto::VERSION,
			user: self.spec.user.clone(),
			tailscale,
			keys: credentials.iter().map(Credential::openssh).collect(),
			prior: Identity::from_env().map(|i| i.hops).unwrap_or_default(),
		};
		let (conn, early) = match dialer {
			Dialer::Direct { endpoint, config } => {
				let addr = addr.ok_or_else(|| unreachable(&"no address"))?;
				let connecting = endpoint
					.connect_with(config.clone(), addr, "tern")
					.map_err(|e| unreachable(&e))?;
				match connecting.into_0rtt() {
					Ok((conn, accepted)) => (Conn::Direct(conn), Some(accepted)),
					Err(connecting) => {
						(Conn::Direct(connecting.await.map_err(|e| unreachable(&e))?), None)
					},
				}
			},
			Dialer::Iroh { client, id } => {
				let conn = overlay::connect(client, *id, self.options.timeout)
					.await
					.map_err(|e| unreachable(&e))?;
				(Conn::Iroh(conn), None)
			},
		};
		let hello = &hello;
		let open = |conn: Conn| async move {
			let (mut send, recv) = conn.open_bi().await.map_err(|e| unreachable(&e))?;
			proto::write_msg(&mut send, hello)
				.await
				.map_err(|e| unreachable(&e))?;
			Ok::<_, ConnectError>((send, recv))
		};
		let first = open(conn.clone()).await;
		let rejected = match early {
			Some(accepted) => !accepted.await,
			None => false,
		};
		// Rejected 0-RTT data is gone: say hello again.
		let streams = if rejected {
			open(conn.clone()).await?
		} else {
			first?
		};
		Ok((conn, streams.0, streams.1))
	}

	/// A failed handshake as the user should see it: a host whose key is
	/// not pinned is [`ConnectError::UnknownHost`], one whose key changed
	/// [`ConnectError::HostKeyMismatch`].
	fn host_error(&self, error: ConnectError) -> ConnectError {
		let Some(got) = self.seen.lock().take() else {
			return error;
		};
		match &self.pinned {
			None if self.vouched.contains(&got) => error,
			None => ConnectError::UnknownHost { fingerprint: got },
			Some(expected) if *expected != got => {
				ConnectError::HostKeyMismatch { expected: expected.clone(), got }
			},
			Some(_) => error,
		}
	}
}

/// What [`Link::pump`] ended with.
enum Pumped {
	/// The connection dropped, why.
	Lost(String),
	/// The client left.
	Done,
}

/// Answers the server's challenge until it accepts (the identity chain it
/// sends comes again, as the daemon records it, in the welcome).
async fn authenticate(
	conn: &Conn,
	send: &mut SendStream,
	recv: &mut RecvStream,
	credentials: &[Credential],
) -> Result<(), ConnectError> {
	let broken = |e: io::Error| ConnectError::Unreachable(e.to_string());
	loop {
		match proto::read_server(recv).await.map_err(broken)? {
			ServerMsg::Challenge { nonce, key, user } => {
				let credential = usize::try_from(key)
					.ok()
					.and_then(|k| credentials.get(k))
					.ok_or_else(|| {
						ConnectError::Protocol(String::from("challenged for a key never offered"))
					})?;
				let exporter = tls::exporter(conn).map_err(broken)?;
				let message = auth::transcript(&exporter, &nonce, &user, &credential.openssh());
				// Signing may wait on the agent (a confirmation, a hardware
				// key): off the loop.
				let credential = credential.clone();
				let signature = tokio::task::spawn_blocking(move || credential.sign(&message))
					.await
					.map_err(|e| ConnectError::NoCredentials(e.to_string()))?
					.map_err(|e| ConnectError::NoCredentials(e.to_string()))?;
				proto::write_msg(send, &ClientMsg::Proof { signature })
					.await
					.map_err(broken)?;
			},
			ServerMsg::Accepted { .. } => return Ok(()),
			ServerMsg::Denied { reason } => return Err(ConnectError::Denied(reason)),
		}
	}
}

/// Starts the readers: the control stream's frames, and every pane and
/// screen stream the server opens, into one channel (each stream's order
/// kept).
fn receive(conn: &Conn, mut control: RecvStream) -> mpsc::UnboundedReceiver<Reply> {
	let (tx, rx) = mpsc::unbounded_channel();
	let tx_control = tx.clone();
	tokio::spawn(tracing::Instrument::instrument(
		async move {
			while let Ok(payload) = proto::read_frame(&mut control, wire::MAX_FRAME).await {
				let bytes = payload.len();
				match Reply::decode(Bytes::from(payload)) {
					Ok(reply) => {
						if tx_control.send(reply).is_err() {
							return;
						}
					},
					Err(DecodeError::Unknown) => {
						tracing::debug!("reply of a newer protocol ignored");
					},
					Err(error @ DecodeError::Malformed) => {
						tracing::warn!(error = %error, bytes, "malformed remote control reply");
					},
				}
			}
		},
		tracing::trace_span!("remote_control_reader"),
	));
	let conn = conn.clone();
	tokio::spawn(tracing::Instrument::instrument(
		async move {
			while let Ok(mut stream) = conn.accept_uni().await {
				let tx = tx.clone();
				tokio::spawn(tracing::Instrument::instrument(
					async move {
						if proto::read_stream_header(&mut stream).await.is_err() {
							return;
						}
						while let Ok(payload) = proto::read_frame(&mut stream, wire::MAX_FRAME).await {
							let bytes = payload.len();
							match Reply::decode(Bytes::from(payload)) {
								Ok(reply) => {
									if tx.send(reply).is_err() {
										return;
									}
								},
								Err(DecodeError::Unknown) => {
									tracing::debug!("reply of a newer protocol ignored");
								},
								Err(error @ DecodeError::Malformed) => {
									tracing::warn!(error = %error, bytes, "malformed remote stream reply");
								},
							}
						}
					},
					tracing::trace_span!("remote_stream_reader"),
				));
			}
			// The connection is gone: the readers' senders drop with it, which
			// ends the pump.
		},
		tracing::debug_span!("remote_stream_accept"),
	));
	rx
}

/// Waits for the welcome and every pane's snapshot, applying them (and
/// whatever else arrives meanwhile). Pane streams are not ordered with the
/// control stream, so a snapshot may come before the welcome.
async fn welcome(session: &mut Session, shared: &Weak<Shared>) -> Result<Welcome, ConnectError> {
	let closed = || ConnectError::Unreachable(String::from("the host closed the connection"));
	let mut snapshots = 0;
	let (welcome, panes) = loop {
		match session.replies.recv().await.ok_or_else(closed)? {
			Reply::Welcome { ids, layout, panes, identity, conn, build, version, plugins, window } => {
				let state = shared.upgrade().ok_or_else(closed)?;
				state.welcomed(conn);
				// Each welcome (a reconnect may reach another build) says
				// whether git sessions run there.
				#[cfg(not(target_os = "ios"))]
				state.git_level(version);
				let welcome = Welcome { ids, layout, identity, conn, build, version, plugins, window };
				break (welcome, panes);
			},
			other => {
				snapshots += u32::from(matches!(other, Reply::Snapshot { .. }));
				shared.upgrade().ok_or_else(closed)?.apply(other);
			},
		}
	};
	while snapshots < panes {
		let reply = session.replies.recv().await.ok_or_else(closed)?;
		snapshots += u32::from(matches!(reply, Reply::Snapshot { .. }));
		shared.upgrade().ok_or_else(closed)?.apply(reply);
	}
	Ok(welcome)
}
