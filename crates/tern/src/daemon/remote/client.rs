//! A window's link to a remote session daemon: connect (directly, or over
//! iroh to an endpoint id), authenticate, then pump the daemon protocol
//! over QUIC on a thread of its own, reconnecting with backoff when the
//! network goes (or the service restarts) and resyncing from fresh
//! snapshots.
//!
//! A host is its key: every authority `known_hosts` pins to the key of the
//! host a link names is a [`Way`] to it, and each attempt races them, the
//! link's own first ([`Link::race`]).

use std::{
	collections::HashSet,
	fmt, io,
	net::SocketAddr,
	path::PathBuf,
	pin::Pin,
	sync::{
		Arc, LazyLock, Weak,
		atomic::{AtomicU64, Ordering},
	},
	task::Poll,
	time::Duration,
};

use bytes::Bytes;
use flume::Sender;
use noq::{RecvStream, SendStream};
use parking_lot::Mutex;
use tokio::{sync::mpsc, time::Instant};

use super::{
	HostSpec, agent,
	auth::{self, Credential, KeySource},
	conn::Conn,
	known::KnownHosts,
	network::{Interfaces, Network},
	overlay,
	proto::{self, Build, ClientMsg, ServerMsg},
	service::Service,
	spec, ssh_config, tls,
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
	/// How long logging in may take (the welcome then takes as long as
	/// the host keeps sending it, within limits), and how long a silent
	/// connection is given before it counts as lost.
	pub timeout:     Duration,
	/// The window key the window attaches as (empty: the first window):
	/// the host keeps a structure per window key.
	pub window:      String,
	/// A "Connect from mobile" code's one-time secret (base64url), sent in
	/// the hello until the host first accepts the client: the host then
	/// authorizes the client's first key ([`super::pair`]).
	pub pair:        Option<String>,
}

impl Default for Options {
	fn default() -> Self {
		Self {
			auth:        Auth::Auto,
			known_hosts: KnownHosts::default_path().unwrap_or_else(|| PathBuf::from("known_hosts")),
			timeout:     Duration::from_secs(10),
			window:      String::new(),
			pair:        None,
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
	/// user, a proof it did not accept, or a session that could not start.
	Denied(Box<Denial>),
	/// Nothing to authenticate with (no agent keys, no key files, not on
	/// the tailnet; hosts reached by endpoint id take only SSH keys).
	NoCredentials(String),
	/// The host did not answer (name, network, timeout).
	Unreachable(Unreachable),
	/// The host answered with something unexpected.
	Protocol(String),
}

/// A refusal, with everything the client knows of it.
///
/// The host answers every failed authentication with the same words after
/// the same delay (an unauthenticated peer learns nothing of its users,
/// keys or policy), so which check failed is in the host's log, not here;
/// what is here is what to look up there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Denial {
	/// The user the client asked to act as (`None`: the host's default).
	pub user:      Option<String>,
	/// The SSH keys offered, in order.
	pub keys:      Vec<OfferedKey>,
	/// Whether the client offered its Tailscale identity too.
	pub tailscale: bool,
	/// When in the handshake the refusal came.
	pub stage:     DenialStage,
	/// The host's words.
	pub reason:    String,
}

/// An SSH key a client offered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfferedKey {
	/// Its algorithm (`ssh-ed25519`, `ecdsa-sha2-nistp256`, …).
	pub algorithm:   String,
	/// Its `SHA256:` fingerprint, as `ssh-keygen -l` shows it.
	pub fingerprint: String,
}

/// When in the handshake a refusal came: the protocol shows the client
/// this much by design (a challenge names the key the host accepted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DenialStage {
	/// Right after the hello: the host challenged no key, so none offered
	/// is both in the user's `authorized_keys` and allowed by an `[[allow]]`
	/// rule of the host's access policy to act as the user (and the
	/// Tailscale identity, if offered, did not count either).
	Hello,
	/// After the proof: the host challenged `key` (listed and allowed for
	/// `user`) and did not accept its signature.
	Proof {
		/// The key challenged.
		key:  OfferedKey,
		/// The user the proof was for.
		user: String,
	},
	/// After authenticating: the login (PAM, the account) or the user's
	/// session daemon failed.
	Session {
		/// The user, when the host said (by challenging a key for them).
		user: Option<String>,
		/// What failed, as the host said (`None` from a host before it
		/// said).
		why:  Option<String>,
	},
}

/// A connection attempt that got no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unreachable {
	/// The ways it went, in the order it took them (none: it failed before
	/// dialing).
	pub ways:    Vec<Way>,
	/// How long it waited, when it ran out of time.
	pub timeout: Option<Duration>,
	/// What went wrong (the first way's, when several went unanswered).
	pub why:     String,
}

/// A way to a host: every authority `known_hosts` pins to the host's key is
/// one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Way {
	/// QUIC over UDP straight to this address.
	Udp(SocketAddr),
	/// QUIC over iroh to this endpoint id.
	Iroh {
		/// The host's endpoint id.
		id:    String,
		/// The relay this client's endpoint uses (`None`: direct paths
		/// only).
		relay: Option<String>,
	},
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
			Self::Denied(denial) => write!(f, "The host refused: {denial}"),
			Self::NoCredentials(why) => write!(f, "Nothing to log in with: {why}"),
			Self::Unreachable(unreachable) => write!(f, "The host did not answer: {unreachable}"),
			Self::Protocol(why) => write!(f, "The host answered unexpectedly: {why}"),
		}
	}
}

impl fmt::Display for Denial {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let who = self.user.as_deref().unwrap_or("its default user");
		let keys = self
			.keys
			.iter()
			.map(ToString::to_string)
			.collect::<Vec<_>>()
			.join(", ");
		let log = "its log (`journalctl -u tern-remote` there, or the output of `tern remote serve`)";
		match &self.stage {
			DenialStage::Hello => {
				write!(f, "{} as {who}", self.reason)?;
				match (keys.is_empty(), self.tailscale) {
					(true, _) => f.write_str(" (only the Tailscale identity was offered)")?,
					(false, true) => write!(f, " (offered the Tailscale identity and {keys})")?,
					(false, false) => write!(f, " (offered {keys})")?,
				}
				let Some(first) = self.keys.first() else {
					return write!(
						f,
						". The host's access.toml needs `tailscale = true` and an [[allow]] rule for \
						 your Tailscale login; {log} says why"
					);
				};
				let home = self
					.user
					.as_deref()
					.map_or_else(|| String::from("the user's ~"), |user| format!("~{user}"));
				let user = self
					.user
					.as_deref()
					.map_or_default(|user| format!(" --user {user}"));
				write!(
					f,
					". To log in, a key must be in {home}/.ssh/authorized_keys on the host and an \
					 [[allow]] rule in its access.toml must let that key act as {who}. To see which is \
					 missing, run on the host `sudo tern remote doctor --host --key {}{user}`, or read \
					 {log}",
					first.fingerprint
				)
			},
			DenialStage::Proof { key, user } => write!(
				f,
				"{} as {user}: it accepted the key {key} but not its signature; {log} says why",
				self.reason
			),
			DenialStage::Session { user, why: Some(why) } => {
				write!(f, "{} as {}: {why}", self.reason, user.as_deref().unwrap_or(who))
			},
			DenialStage::Session { user, why: None } => write!(
				f,
				"{} as {}: it authenticated you, but the login failed (PAM, the account or the \
				 session daemon); {log} says why",
				self.reason,
				user.as_deref().unwrap_or(who)
			),
		}
	}
}

impl fmt::Display for OfferedKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "{} {}", self.algorithm, self.fingerprint)
	}
}

impl OfferedKey {
	/// The key `credential` signs with.
	fn of(credential: &Credential) -> Self {
		let key = credential.public();
		Self { algorithm: key.algorithm().to_owned(), fingerprint: key.fingerprint() }
	}
}

impl fmt::Display for Unreachable {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self.timeout {
			Some(timeout) => write!(f, "no answer within {} s", timeout.as_secs_f32())?,
			None => f.write_str(&self.why)?,
		}
		for (at, way) in self.ways.iter().enumerate() {
			write!(f, "{}{way}", if at == 0 { " " } else { " nor " })?;
		}
		// Silence over UDP alone: the usual sign of UDP that does not get
		// through.
		let mut ports = Vec::new();
		for way in &self.ways {
			match way {
				Way::Udp(addr) if !ports.contains(&addr.port()) => ports.push(addr.port()),
				Way::Udp(_) => {},
				Way::Iroh { .. } => return Ok(()),
			}
		}
		if self.timeout.is_none() || ports.is_empty() {
			return Ok(());
		}
		let noun = if ports.len() == 1 { "port" } else { "ports" };
		let ports = ports
			.iter()
			.map(ToString::to_string)
			.collect::<Vec<_>>()
			.join(", ");
		write!(
			f,
			" (UDP {noun} {ports} must reach the host and its replies come back; SSH and TCP tunnels \
			 don't carry it. A host that only SSH reaches can be reached by its endpoint id over \
			 iroh instead)"
		)
	}
}

impl fmt::Display for Way {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Udp(addr) => write!(f, "over UDP to {addr}"),
			Self::Iroh { id, relay: Some(relay) } => {
				write!(f, "over iroh to endpoint {id} via relay {relay}")
			},
			Self::Iroh { id, relay: None } => {
				write!(f, "over iroh to endpoint {id} (no relay: direct paths only)")
			},
		}
	}
}

impl Unreachable {
	/// No answer, for `why`, before the way is known.
	fn new(why: impl fmt::Display) -> Self {
		Self { ways: Vec::new(), timeout: None, why: why.to_string() }
	}
}

impl std::error::Error for ConnectError {}

impl ConnectError {
	/// [`Self::Unreachable`] for `why`.
	fn unreachable(why: impl fmt::Display) -> Self {
		Self::Unreachable(Unreachable::new(why))
	}

	/// A handshake answer [`proto::read_server`] could not read: the host
	/// did answer when it answered what this build doesn't read (an older
	/// Tern, say), which is [`Self::Protocol`]; else the stream broke.
	fn answer(error: io::Error) -> Self {
		if error.kind() == io::ErrorKind::InvalidData {
			Self::Protocol(error.to_string())
		} else {
			Self::unreachable(error)
		}
	}

	/// The same error, saying it went by `ways` when it is
	/// [`Self::Unreachable`] and says nothing of its ways.
	fn via(self, ways: &[Way]) -> Self {
		match self {
			Self::Unreachable(Unreachable { ways: none, timeout, why }) if none.is_empty() => {
				Self::Unreachable(Unreachable { ways: ways.to_vec(), timeout, why })
			},
			other => other,
		}
	}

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
/// The welcome has arrived when this returns; pane screens stream in
/// behind it. Blocks (call it off the UI thread); the link then lives on a
/// thread of its own until every clone of the [`Client`] is gone or
/// detached.
///
/// # Errors
/// See [`ConnectError`].
pub fn connect_with(spec: &HostSpec, options: &Options) -> Result<(Client, Welcome), ConnectError> {
	let known = KnownHosts::at(&options.known_hosts);
	let link = Link::new(spec, options, &known);
	let (pinned, seen) = (link.pinned.clone(), Arc::clone(&link.seen));
	let (tx, rx) = mpsc::unbounded_channel();
	let (retry, retries) = mpsc::unbounded_channel();
	let shared = Arc::new(Shared::new(Box::new(Remote { tx, rtt: Arc::clone(&link.rtt), retry })));
	let (first_tx, first_rx) = flume::bounded(1);
	let weak = Arc::downgrade(&shared);
	stencil_thread::Builder::new(format!("tern-remote-{}", spec.name()), stencil_thread::Qos::User)
		.spawn(move || {
			let runtime = match tokio::runtime::Builder::new_current_thread()
				.enable_all()
				.build()
			{
				Ok(runtime) => runtime,
				Err(error) => {
					let _ = first_tx.send(Err(ConnectError::unreachable(error)));
					return;
				},
			};
			runtime.block_on(link.run(weak, rx, retries, first_tx));
		})
		.map_err(ConnectError::unreachable)?;
	match first_rx.recv() {
		Ok(Ok(welcome)) => {
			remember(spec, &known, pinned.as_deref(), seen.lock().clone());
			Ok((Client::from_shared(shared), welcome))
		},
		Ok(Err(error)) => Err(error),
		Err(_) => Err(ConnectError::unreachable("the connection thread stopped")),
	}
}

/// Dials `spec`, checks its pinned key and authenticates, then hangs up
/// before the daemon's hello: whether a login would work — the identity
/// chain the host verified — and why not (`tern remote doctor`). Pins
/// nothing; a host whose key is not pinned (nor vouched for) is
/// [`ConnectError::UnknownHost`] before any key is offered. Blocks. The
/// host does log the client in (and starts its session daemon) before
/// accepting it.
///
/// # Errors
/// See [`ConnectError`].
pub(super) fn probe(spec: &HostSpec, options: &Options) -> Result<Identity, ConnectError> {
	let mut link = Link::new(spec, options, &KnownHosts::at(&options.known_hosts));
	// The diagnosis is of the way `spec` names, not of the host's others.
	link.ways.truncate(1);
	let runtime = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
		.map_err(ConnectError::unreachable)?;
	runtime.block_on(async {
		let dialer = link.dialer()?;
		let tried = Mutex::new(Vec::new());
		let login = link.login(&dialer, &tried, None, None);
		let outcome = tokio::time::timeout(options.timeout, login).await;
		let login = settle(outcome, &tried.lock(), options.timeout)?;
		login.conn.close(0, b"bye");
		let _ = tokio::time::timeout(options.timeout, dialer.wait_idle()).await;
		Ok(login.identity)
	})
}

/// Logs in to `spec`'s service asking to update it, and runs `then` on the
/// login (on the link's runtime) before hanging up.
fn update_login<T>(
	spec: &HostSpec,
	options: &Options,
	then: impl AsyncFnOnce(&mut Login) -> Result<T, String>,
) -> Result<T, String> {
	let mut link = Link::new(spec, options, &KnownHosts::at(&options.known_hosts));
	link.update = true;
	let runtime = tokio::runtime::Builder::new_current_thread()
		.enable_all()
		.build()
		.map_err(|e| e.to_string())?;
	runtime.block_on(async {
		let dialer = link.dialer().map_err(|e| e.to_string())?;
		let tried = Mutex::new(Vec::new());
		let login = link.login(&dialer, &tried, None, None);
		let outcome = tokio::time::timeout(options.timeout, login).await;
		let mut login = settle(outcome, &tried.lock(), options.timeout).map_err(|e| e.to_string())?;
		let result = then(&mut login).await;
		login.conn.close(0, b"bye");
		let _ = tokio::time::timeout(options.timeout, dialer.wait_idle()).await;
		result
	})
}

/// What `spec`'s Tern service is ([`Service::default`] from one too old to
/// say), asked on a login that starts no session there (a service too old
/// to know such logins starts one all the same). Blocks.
///
/// # Errors
/// What connecting failed with, for people.
pub(super) fn service_of(spec: &HostSpec, options: &Options) -> Result<Service, String> {
	update_login(spec, options, async |login: &mut Login| {
		Ok(login.service.clone().unwrap_or_default())
	})
}

/// Has `spec`'s Tern service install `build` (resolved for its target) and
/// start again as it, reporting the download's progress (bytes, size):
/// `Ok(true)` once installed (the host's windows reconnect at once),
/// `Ok(false)` when it runs that build already. Blocks.
///
/// # Errors
/// Connecting failed, the service takes no updates over the link (saying
/// what to do instead), or it could not install the build (its words).
pub(super) fn update_service(
	spec: &HostSpec,
	options: &Options,
	build: &Build,
	progress: &mut dyn FnMut(u64, u64),
) -> Result<bool, String> {
	update_login(spec, options, async |login: &mut Login| {
		let service = login.service.clone().unwrap_or_default();
		if !service.updates {
			return Err(if service.silent() {
				String::from(
					"The host runs a Tern from before updates over the link: run tern remote update \
					 there.",
				)
			} else if service.system {
				String::from("The host runs Tern's system service: run sudo tern remote update there.")
			} else {
				String::from("The host's Tern can't update itself over the link.")
			});
		}
		let broken = |e: io::Error| format!("The host stopped answering: {e}");
		proto::write_msg(&mut login.send, &ClientMsg::Update(build.clone()))
			.await
			.map_err(broken)?;
		loop {
			match proto::read_server(&mut login.recv).await.map_err(broken)? {
				ServerMsg::UpdateProgress { downloaded, size } => progress(downloaded, size),
				ServerMsg::Updated(outcome) => return outcome,
				other => {
					return Err(format!("The host answered the update unexpectedly: {other:?}"));
				},
			}
		}
	})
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
	/// An encoded git request ([`Request::Git`]) and the git epoch it was
	/// made in ([`Shared::git_current`]): once the link dropped since, it
	/// is dropped instead of reaching the next connection.
	Git {
		/// The request.
		frame: Vec<u8>,
		/// Its epoch.
		epoch: u64,
	},
	/// Disconnect for good.
	Close,
}

impl Outgoing {
	/// The frame to write on the link's current connection: `None` for
	/// [`Outgoing::Close`], and for a git request from before the link last
	/// dropped (its engine or find ended with that connection; the reopen
	/// asks again what still matters, and a mutation's failure was
	/// reported).
	fn current(self, shared: &Weak<Shared>) -> Option<Vec<u8>> {
		match self {
			Self::Frame(frame) => Some(frame),
			Self::Git { frame, epoch } => shared
				.upgrade()
				.is_some_and(|state| state.git_current(epoch))
				.then_some(frame),
			Self::Close => None,
		}
	}
}

/// What the window asks of the link beside its requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
	/// Connect afresh now ([`Client::reconnect`]).
	Retry,
	/// The app came back to the front ([`Client::check_link`]): make sure
	/// the connection still answers.
	Check,
}

/// The [`Transport`] of a remote client: requests queue for the link's
/// thread (and wait out outages there).
struct Remote {
	/// To the link.
	tx:    mpsc::UnboundedSender<Outgoing>,
	/// Smoothed RTT in microseconds (0: unknown).
	rtt:   Arc<AtomicU64>,
	/// The window's asks ([`Ask`]): beside the requests, which wait out a
	/// stalled write or an outage.
	retry: mpsc::UnboundedSender<Ask>,
}

impl Transport for Remote {
	fn send(&self, request: &Request) {
		let _ = self.tx.send(Outgoing::Frame(request.encode()));
	}

	fn send_git(&self, request: &Request, epoch: u64) {
		let _ = self
			.tx
			.send(Outgoing::Git { frame: request.encode(), epoch });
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

	fn reconnect(&self) {
		let _ = self.retry.send(Ask::Retry);
	}

	fn check(&self) {
		let _ = self.retry.send(Ask::Check);
	}
}

/// A live, authenticated connection.
struct Session {
	/// The QUIC connection.
	conn:      Conn,
	/// Frames for the control stream's writer ([`write_control`]).
	frames:    mpsc::UnboundedSender<Vec<u8>>,
	/// How each frame handed to the writer went, in order.
	written:   mpsc::UnboundedReceiver<io::Result<()>>,
	/// Replies from the control and pane streams, in stream order.
	replies:   mpsc::UnboundedReceiver<Reply>,
	/// This connection's scrollback, kept behind each pane's screen.
	histories: Histories,
}

/// Puts a connection's scrollback behind its pane's screen. A pane's
/// [`Reply::History`] rides a stream of its own ([`wire::Route::History`])
/// and may come before the pane's [`Reply::Snapshot`], whose fresh
/// terminal would replace the one the scrollback went to; so it is held
/// until that snapshot was applied (whatever other panes' snapshots came
/// meanwhile). What it holds goes with the connection.
#[derive(Default)]
struct Histories {
	/// The panes whose snapshot this connection applied.
	shown: HashSet<u64>,
	/// Scrollback waiting for its pane's snapshot, in the order it came.
	held:  Vec<Reply>,
}

impl Histories {
	/// Hands `reply` to `apply`, unless it is scrollback of a pane whose
	/// snapshot has not come; a snapshot is followed by the scrollback held
	/// for its pane.
	fn pass(&mut self, reply: Reply, mut apply: impl FnMut(Reply)) {
		let history_of = |reply: &Reply| match reply {
			Reply::History { pane, .. } => Some(*pane),
			_ => None,
		};
		if let Some(pane) = history_of(&reply)
			&& !self.shown.contains(&pane)
		{
			self.held.push(reply);
			return;
		}
		let Reply::Snapshot { pane, .. } = reply else {
			apply(reply);
			return;
		};
		apply(reply);
		self.shown.insert(pane);
		if self.held.iter().any(|r| history_of(r) == Some(pane)) {
			let (now, later): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
				.into_iter()
				.partition(|r| history_of(r) == Some(pane));
			self.held = later;
			now.into_iter().for_each(apply);
		}
	}
}

/// Starts the control stream's writer: it writes each frame handed to it,
/// in order, and answers each with the outcome. A write waiting on the
/// peer (for flow-control credit a dead path never grants) then never
/// holds up the pump's stall watch; the pump hands over one frame at a
/// time, so what it has not handed over stays in its queue, which outlives
/// the connection.
fn write_control(
	mut control: SendStream,
) -> (mpsc::UnboundedSender<Vec<u8>>, mpsc::UnboundedReceiver<io::Result<()>>) {
	let (frames, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
	let (done, written) = mpsc::unbounded_channel();
	tokio::spawn(tracing::Instrument::instrument(
		async move {
			while let Some(frame) = queue.recv().await {
				let outcome = proto::write_frame(&mut control, &frame).await;
				let failed = outcome.is_err();
				if done.send(outcome).is_err() || failed {
					return;
				}
			}
		},
		tracing::trace_span!("remote_control_writer"),
	));
	(frames, written)
}

/// The link: connects and reconnects.
struct Link {
	/// Where.
	spec:    HostSpec,
	/// How.
	options: Options,
	/// The key pinned for the spec's authority, if any.
	pinned:  Option<String>,
	/// The host's key as the link knows it: an endpoint id's (the id is the
	/// key), else the pinned one.
	key:     Option<String>,
	/// Keys trusted without asking when nothing is pinned: those of the
	/// endpoint ids in `known_hosts`.
	vouched: Vec<String>,
	/// Every way to the host, the spec first: the other authorities
	/// `known_hosts` pins to its key, each with the spec's user.
	ways:    Vec<HostSpec>,
	/// The key the host presented on the connection last logged in over
	/// (`None`: a resumed session, or iroh, which checks the key itself).
	seen:    Arc<Mutex<Option<String>>>,
	/// Where the smoothed RTT goes.
	rtt:     Arc<AtomicU64>,
	/// Its logins ask to update the service rather than for a session.
	update:  bool,
	/// The pairing secret its hellos carry until a login is accepted
	/// ([`Options::pair`]): spent then, so reconnects go without it.
	pair:    Mutex<Option<String>>,
	/// The window key its hellos ask for: [`Options::window`], then the one
	/// the host's last welcome gave (it may hand a window sessions it kept
	/// under another key), so a reconnect gets the same sessions back.
	window:  Mutex<String>,
}

/// How a link reaches its host: a lane per way, and what they dial from,
/// kept across attempts.
struct Dialer {
	/// The lanes, the spec's first ([`Link::ways`]).
	lanes:     Vec<Lane>,
	/// The endpoints direct ways dial from, the IPv4 one and the IPv6 one,
	/// each made when a way of its family first needs it.
	endpoints: [Mutex<Option<noq::Endpoint>>; 2],
	/// The process's shared iroh endpoint, once an iroh way needed it.
	iroh:      Mutex<Option<overlay::Client>>,
}

/// A way to the host, and what dialing it keeps between attempts.
struct Lane {
	/// The host as this way names it.
	spec: HostSpec,
	/// How it is dialed.
	leg:  Leg,
	/// The key the host presented in this way's last handshake.
	seen: Arc<Mutex<Option<String>>>,
}

/// How a [`Lane`] is dialed.
enum Leg {
	/// Straight to its address, with TLS and transport settings of its own
	/// (they keep the session tickets that make reconnects quick, and leave
	/// what the host presented in the lane's `seen`).
	Direct(noq::ClientConfig),
	/// Over iroh to the host's endpoint id, which iroh checks is its key.
	Iroh(iroh::EndpointId),
}

/// How a way reaches the host this attempt, which orders the race
/// ([`order`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
	/// Directly, over a private network ([`Interfaces::toward`]).
	Network,
	/// Over iroh.
	Iroh,
	/// Directly, any other way (or not at all: its name did not resolve).
	Direct,
}

/// What the lanes of one connection attempt share.
struct Attempt<'a> {
	/// The ways dialed so far, in order; only the winner's once one won.
	tried:       &'a Mutex<Vec<Way>>,
	/// The round trip direct handshakes start from: a reconnect's last
	/// measured one ([`tls::client_transport`]).
	rtt:         Option<Duration>,
	/// The keys to offer, loaded when a way first needs them.
	credentials: tokio::sync::OnceCell<Vec<Credential>>,
	/// This machine's private networks, listed when a way first asks.
	interfaces:  LazyLock<Interfaces>,
}

/// A lane's address and the network the system routes it over, or why it
/// has none.
type Resolved = Result<(SocketAddr, Option<Network>), ConnectError>;

/// A way's handshake, done as far as the host's key.
struct Reached {
	/// The lane's index.
	lane:      usize,
	/// The QUIC connection.
	conn:      Conn,
	/// Whether the host takes the 0-RTT data the hello may go as, when the
	/// connection is a resumed session's yet unconfirmed.
	early:     Option<noq::ZeroRttAccepted>,
	/// Which way it went.
	way:       Way,
	/// Whether the Tailscale identity is offered that way.
	tailscale: bool,
}

/// How often [`Link::pump`] looks at what the connection heard.
const TICK: Duration = Duration::from_millis(250);
/// The least silence after which a connection counts as stalled: three
/// keep-alive intervals ([`tls::KEEP_ALIVE`]) without a packet.
const STALL: Duration = Duration::from_secs(3);
/// The silence after the app came back to the front ([`Ask::Check`]) past
/// which a connection counts as stalled: a keep-alive interval and a half,
/// as a live one answers the first keep-alive (or a direct one's move to a
/// fresh socket) by then.
const WAKE_STALL: Duration = Duration::from_millis(1500);
/// The most a reconnect attempt's login may take: a network that is gone
/// gets a fresh attempt (and socket) this often rather than once per
/// [`Options::timeout`].
const RECONNECT_DEADLINE: Duration = Duration::from_secs(4);
/// The most a handshake may take in all while the host keeps sending its
/// welcome ([`Watch`]): a link that only trickles gets a fresh attempt
/// rather than holding this one forever.
const WELCOME_MOST: Duration = Duration::from_mins(2);
/// How long a race gives each way before the next one starts too (at once
/// when one fails, [`Link::race`]).
const STAGGER: Duration = Duration::from_millis(250);

/// A reconnect's attempts: which comes next.
#[derive(Clone, Copy, Debug, Default)]
struct Retries {
	/// Attempts started so far (since the user last asked).
	started: u32,
}

impl Retries {
	/// Starts the next attempt: its number, from 1 (its [`backoff`]).
	const fn next_attempt(&mut self) -> u32 {
		self.started += 1;
		self.started
	}

	/// The user asked to retry: the next attempt is the first again, with
	/// no backoff.
	const fn restart(&mut self) {
		self.started = 0;
	}
}

/// How long a handshake past its login may go on: until the attempt's
/// deadline, and past it while the host keeps sending (the welcome of a
/// large session over a slow link), but not once it went quiet for the
/// stall window nor past [`WELCOME_MOST`] in all.
#[derive(Clone, Copy, Debug)]
struct Watch {
	/// Stream frames received so far ([`Conn::streamed`]).
	heard: u64,
	/// When that count last moved (or the login ended).
	moved: Instant,
	/// The attempt's own deadline.
	due:   Instant,
	/// When it ends however much arrives.
	most:  Instant,
}

/// Why a handshake ran out of time ([`Watch::check`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Late {
	/// Nothing came for this long, past the deadline.
	Quiet(Duration),
	/// It was still coming after [`WELCOME_MOST`].
	Slow,
}

impl fmt::Display for Late {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Quiet(quiet) => {
				write!(f, "it went quiet for {:.0} s while sending the session", quiet.as_secs_f32())
			},
			Self::Slow => {
				write!(f, "it was still sending the session after {} s", WELCOME_MOST.as_secs())
			},
		}
	}
}

impl Watch {
	/// For an attempt that started at `start` with `deadline`, its login
	/// ending at `now` with `heard` stream frames received.
	fn new(heard: u64, start: Instant, deadline: Duration, now: Instant) -> Self {
		Self { heard, moved: now, due: start + deadline, most: start + WELCOME_MOST }
	}

	/// Notes that `heard` stream frames have arrived by `now`; `Err` once
	/// the handshake should end: quiet for `quiet` past its deadline, or
	/// past [`WELCOME_MOST`].
	fn check(&mut self, heard: u64, now: Instant, quiet: Duration) -> Result<(), Late> {
		if heard != self.heard {
			self.heard = heard;
			self.moved = now;
		}
		if now >= self.most {
			return Err(Late::Slow);
		}
		if now >= self.due && now.duration_since(self.moved) >= quiet {
			return Err(Late::Quiet(quiet));
		}
		Ok(())
	}
}

/// Backoff before reconnect attempt `attempt` (from 1): none for the
/// first, then 250 ms doubling to 2 s, less up to a fifth at random so
/// windows do not stampede.
fn backoff(attempt: u32) -> Duration {
	if attempt <= 1 {
		return Duration::ZERO;
	}
	let base = Duration::from_millis(250)
		.saturating_mul(1 << (attempt - 2).min(3))
		.min(Duration::from_secs(2));
	let mut jitter = [0u8; 1];
	let _ = getrandom::fill(&mut jitter);
	base.saturating_sub(base / 5 * u32::from(jitter[0]) / 255)
}

/// How long a connection whose round trip takes `rtt` may go unheard
/// before it counts as stalled: [`STALL`], or four round trips on a slow
/// path.
fn stall_after(rtt: Option<Duration>) -> Duration {
	rtt.map_or(STALL, |rtt| STALL.max(rtt.saturating_mul(4)))
}

/// Moves `endpoint` to a fresh UDP socket of its address family: the old
/// one may be bound to a network that is gone, and QUIC migrates its
/// connection, if any, to the new one (iroh follows network changes by
/// itself).
fn rebind(endpoint: &noq::Endpoint) {
	let local = endpoint
		.local_addr()
		.map_or_else(|_| SocketAddr::from(([0u8; 4], 0)), |a| SocketAddr::new(a.ip(), 0));
	match std::net::UdpSocket::bind(local).and_then(|socket| endpoint.rebind(socket)) {
		Ok(()) => tracing::debug!("remote client moved to a fresh socket"),
		Err(error) => tracing::debug!(error = %error, "cannot move remote client to a fresh socket"),
	}
}

impl Dialer {
	/// The endpoint direct ways of an address family (`v6`) dial from,
	/// made on first use.
	fn endpoint(&self, v6: bool) -> Result<noq::Endpoint, ConnectError> {
		let mut slot = self.endpoints[usize::from(v6)].lock();
		if let Some(endpoint) = &*slot {
			return Ok(endpoint.clone());
		}
		let any = if v6 {
			SocketAddr::from(([0u16; 8], 0))
		} else {
			SocketAddr::from(([0u8; 4], 0))
		};
		let endpoint = noq::Endpoint::client(any).map_err(ConnectError::unreachable)?;
		*slot = Some(endpoint.clone());
		Ok(endpoint)
	}

	/// The process's iroh endpoint, made on first use (off the loop: making
	/// it blocks until it is bound).
	async fn iroh(&self) -> Result<overlay::Client, ConnectError> {
		let made = self.iroh.lock().clone();
		if let Some(client) = made {
			return Ok(client);
		}
		let client = tokio::task::spawn_blocking(overlay::client)
			.await
			.map_err(ConnectError::unreachable)?
			.map_err(|e| ConnectError::unreachable(format!("iroh: {e}")))?;
		*self.iroh.lock() = Some(client.clone());
		Ok(client)
	}

	/// The direct endpoints made so far.
	fn made(&self) -> impl Iterator<Item = noq::Endpoint> {
		self.endpoints.iter().filter_map(|slot| slot.lock().clone())
	}

	/// Moves every direct endpoint to a fresh socket ([`rebind`]).
	fn rebind(&self) {
		self.made().for_each(|endpoint| rebind(&endpoint));
	}

	/// Waits until every direct endpoint's connections have closed.
	async fn wait_idle(&self) {
		for endpoint in self.made() {
			endpoint.wait_idle().await;
		}
	}
}

/// A connection authenticated by [`Link::login`], its control stream
/// ready for the daemon's hello (or already carrying it).
struct Login {
	/// The QUIC connection.
	conn:     Conn,
	/// The control stream's sending half.
	send:     SendStream,
	/// Its receiving half.
	recv:     RecvStream,
	/// The identity chain the host verified.
	identity: Identity,
	/// What the service said it is (`None`: a build before updates over
	/// the link).
	service:  Option<Service>,
	/// Whether nothing is left of the daemon's hello to write: it went out
	/// right behind the proof, or [`Link::login`] was given none.
	greeted:  bool,
}

impl Link {
	/// A link to `spec` checking the host's key against `known`.
	fn new(spec: &HostSpec, options: &Options, known: &KnownHosts) -> Self {
		let pinned = known.pinned(&spec.authority());
		// A host reached by name whose key is an endpoint id already known
		// (the id is the key) needs no confirmation.
		let vouched = if pinned.is_none() && spec.endpoint_id().is_none() {
			known
				.entries()
				.iter()
				.filter_map(|(authority, _)| spec::endpoint_id(authority))
				.map(|id| tls::endpoint_fingerprint(&id))
				.collect()
		} else {
			Vec::new()
		};
		let key = spec
			.endpoint_id()
			.map(|id| tls::endpoint_fingerprint(&id))
			.or_else(|| pinned.clone());
		// A host is its key: whatever else is pinned to it reaches it too.
		let mut ways = vec![spec.clone()];
		for authority in key.as_deref().map_or_default(|key| known.ways(key)) {
			let Ok(way) = authority.parse::<HostSpec>() else {
				continue;
			};
			let way = HostSpec { user: spec.user.clone(), ..way };
			if !ways.iter().any(|w| w.authority() == way.authority()) {
				ways.push(way);
			}
		}
		Self {
			spec: spec.clone(),
			options: options.clone(),
			pinned,
			key,
			vouched,
			ways,
			seen: Arc::new(Mutex::new(None)),
			rtt: Arc::new(AtomicU64::new(0)),
			update: false,
			pair: Mutex::new(options.pair.clone()),
			window: Mutex::new(options.window.clone()),
		}
	}

	/// Connects, reports the first handshake on `first`, then pumps and
	/// reconnects (at once when `retry` hears the window ask) until the
	/// client is gone, detaches or the host refuses.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_client")]
	async fn run(
		self,
		shared: Weak<Shared>,
		mut requests: mpsc::UnboundedReceiver<Outgoing>,
		mut retry: mpsc::UnboundedReceiver<Ask>,
		first: Sender<Result<Welcome, ConnectError>>,
	) {
		let dialer = match self.dialer() {
			Ok(dialer) => dialer,
			Err(error) => {
				let _ = first.send(Err(error));
				return;
			},
		};
		let mut session = match self
			.establish(&dialer, &shared, self.options.timeout, None)
			.await
		{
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
			let lost = match self
				.pump(&dialer, &mut session, &shared, &mut requests, &mut retry)
				.await
			{
				Pumped::Lost(why) => {
					tracing::warn!("remote connection lost");
					why
				},
				Pumped::Done => {
					tracing::info!("remote client disconnected");
					session.conn.close(0, b"bye");
					// The shared iroh endpoint sends the close on its own.
					dialer.wait_idle().await;
					return;
				},
			};
			let Some(state) = shared.upgrade() else {
				return;
			};
			state.end_pending("the connection dropped");
			drop(state);
			match self
				.reconnect(&dialer, &shared, &requests, &mut retry, lost)
				.await
			{
				Some(next) => session = next,
				None => return,
			}
		}
	}

	/// How to reach the host: a lane per way, an endpoint id's over the
	/// process's iroh endpoint, any other straight to its address, trusting
	/// the host's key (or, nothing pinned, those vouched for). An endpoint
	/// id that is no key fails the spec's way, and leaves out another.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_dialer")]
	fn dialer(&self) -> Result<Dialer, ConnectError> {
		let trusted: Vec<String> = self.key.iter().chain(&self.vouched).cloned().collect();
		let mut lanes = Vec::with_capacity(self.ways.len());
		for (at, spec) in self.ways.iter().enumerate() {
			let seen = Arc::new(Mutex::new(None));
			let leg = match spec
				.endpoint_id()
				.map(|id| iroh::EndpointId::from_bytes(&id))
			{
				Some(Ok(id)) => Leg::Iroh(id),
				Some(Err(e)) if at == 0 => {
					return Err(ConnectError::Protocol(format!("{}: {e}", spec.host)));
				},
				Some(Err(_)) => continue,
				None => Leg::Direct(
					tls::client_config(trusted.clone(), Arc::clone(&seen), self.options.timeout)
						.map_err(|e| ConnectError::Protocol(e.to_string()))?,
				),
			};
			lanes.push(Lane { spec: spec.clone(), leg, seen });
		}
		tracing::debug!(ways = lanes.len(), "remote dialer ready");
		Ok(Dialer { lanes, endpoints: Default::default(), iroh: Mutex::new(None) })
	}

	/// Applies replies and sends requests until the connection drops
	/// ([`Pumped::Lost`]) or the client leaves ([`Pumped::Done`]).
	///
	/// A connection that hears nothing for [`stall_after`] its round trip
	/// (keep-alives make sure a live one hears something every second) is
	/// [`LinkState::Stalled`]: a direct one moves to a fresh socket, in
	/// case the network under the old one went, and requests keep going
	/// into the connection, which delivers them when the path is back. The
	/// first packet heard after that makes it [`LinkState::Connected`]
	/// again — the same connection, so nothing is resynced; a path that
	/// stays dead ends at the idle timeout and the link reconnects, or
	/// sooner when the user asks (`retry`; an ask while the connection
	/// answers is dropped).
	///
	/// The app coming back to the front ([`Ask::Check`]) puts the
	/// connection on notice: its clocks stopped while the device slept, so
	/// neither the stall watch nor the idle timeout counted the time the
	/// host may have hung up in. A direct one moves to a fresh socket at
	/// once; then, silent for [`WAKE_STALL`], it is stalled, and silent
	/// for [`stall_after`] its round trip, it reconnects without waiting
	/// out the idle timeout (up to [`Options::timeout`], or the 30 s iroh
	/// keeps a relayed path).
	async fn pump(
		&self,
		dialer: &Dialer,
		session: &mut Session,
		shared: &Weak<Shared>,
		requests: &mut mpsc::UnboundedReceiver<Outgoing>,
		retry: &mut mpsc::UnboundedReceiver<Ask>,
	) -> Pumped {
		let mut tick = tokio::time::interval(TICK);
		tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
		// The datagrams received so far, and when that count last moved.
		let mut heard = (session.conn.received(), Instant::now());
		let mut stalled = false;
		// The app came back to the front and nothing was heard since.
		let mut woke = false;
		// A frame is with the writer: the next request waits in the queue.
		let mut writing = false;
		let gone = || String::from("the control stream closed");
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
					session.histories.pass(reply, |r| state.apply(r));
					while let Ok(more) = session.replies.try_recv() {
						session.histories.pass(more, |r| state.apply(r));
					}
					state.wake();
				},
				outgoing = requests.recv(), if !writing => match outgoing {
					Some(Outgoing::Close) | None => return Pumped::Done,
					Some(outgoing) => {
						if let Some(frame) = outgoing.current(shared) {
							if session.frames.send(frame).is_err() {
								return Pumped::Lost(gone());
							}
							writing = true;
						}
					},
				},
				written = session.written.recv(), if writing => match written {
					Some(Ok(())) => writing = false,
					Some(Err(error)) => return Pumped::Lost(error.to_string()),
					None => return Pumped::Lost(gone()),
				},
				Some(ask) = retry.recv() => {
					if stalled {
						tracing::info!(?ask, "remote link reconnecting as asked");
						session.conn.close(0, b"bye");
						return Pumped::Lost(String::from("reconnecting as asked"));
					}
					if ask == Ask::Check {
						tracing::debug!("remote link checked after the app came back");
						woke = true;
						heard = (session.conn.received(), Instant::now());
						dialer.rebind();
					}
				},
				_ = tick.tick() => {
					let Some(state) = shared.upgrade() else {
						return Pumped::Done;
					};
					let rtt = session.conn.rtt();
					if let Some(rtt) = rtt {
						let micros = u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX).max(1);
						self.rtt.store(micros, Ordering::Relaxed);
					}
					let received = session.conn.received();
					let quiet = if woke { WAKE_STALL } else { stall_after(rtt) };
					if received != heard.0 {
						heard = (received, Instant::now());
						woke = false;
						if std::mem::take(&mut stalled) {
							tracing::info!("remote link answering again");
							state.push(Update::Link(LinkState::Connected));
							state.wake();
						}
					} else if woke && heard.1.elapsed() >= stall_after(rtt) {
						tracing::info!(
							silent_ms = heard.1.elapsed().as_millis(),
							"remote link silent since the app came back"
						);
						session.conn.close(0, b"bye");
						return Pumped::Lost(String::from("no answer since the app came back"));
					} else if !stalled && heard.1.elapsed() >= quiet {
						stalled = true;
						tracing::info!(silent_ms = heard.1.elapsed().as_millis(), "remote link stalled");
						state.push(Update::Link(LinkState::Stalled));
						state.wake();
						dialer.rebind();
					}
				},
			}
		}
	}

	/// Tries again with backoff until it works, the host refuses for good
	/// (`None` after [`LinkState::Failed`] and [`Update::Lost`]), or the
	/// client is gone. The user asking (`retry`) ends the wait between
	/// attempts and starts the count over; an attempt in flight goes on (a
	/// quiet host ends it soon enough), and the next one follows at once.
	/// Direct ways' attempts start from the round trip the lost connection
	/// measured ([`tls::client_transport`]), so a lost handshake packet is
	/// sent again within a few round trips rather than after a second.
	#[tracing::instrument(level = "debug", skip_all, name = "remote_reconnect")]
	async fn reconnect(
		&self,
		dialer: &Dialer,
		shared: &Weak<Shared>,
		requests: &mpsc::UnboundedReceiver<Outgoing>,
		retry: &mut mpsc::UnboundedReceiver<Ask>,
		mut error: String,
	) -> Option<Session> {
		let measured = match self.rtt.swap(0, Ordering::Relaxed) {
			0 => None,
			micros => Some(Duration::from_micros(micros)),
		};
		let mut retries = Retries::default();
		loop {
			// Asked while the last attempt ran: this one is the first again.
			while retry.try_recv().is_ok() {
				retries.restart();
			}
			let attempt = retries.next_attempt();
			tracing::debug!(attempt, "reconnecting remote client");
			{
				let state = shared.upgrade()?;
				state.push(Update::Link(LinkState::Reconnecting { attempt, error: error.clone() }));
				state.wake();
			}
			if wait_out(backoff(attempt), retry).await {
				retries.restart();
				continue;
			}
			if requests.is_closed() || shared.strong_count() == 0 {
				return None;
			}
			dialer.rebind();
			let deadline = self.options.timeout.min(RECONNECT_DEADLINE);
			match self.establish(dialer, shared, deadline, measured).await {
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
					state.reopen_gits();
					state.reopen_screens();
					state.reopen_procs();
					state.reopen_profiles();
					state.reopen_omps();
					state.reopen_notebooks();
					state.reopen_sqlites();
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
	}

	/// Connects and authenticates (the daemon's hello right behind the
	/// proof) within `deadline`, then reads the welcome for as long as the
	/// host keeps sending ([`Watch`]): a large one over a slow link takes
	/// what it takes, while a host gone quiet past `deadline` fails the
	/// attempt, its connection closed so it stops sending. Pane snapshots
	/// are not waited for: they stream in behind it and [`Self::pump`]
	/// applies them, so a slow link is connected as soon as it is welcomed
	/// rather than timing out while screens transfer. Direct handshakes
	/// start from `rtt` when given ([`Attempt::rtt`]).
	#[tracing::instrument(level = "debug", skip_all, name = "remote_establish")]
	async fn establish(
		&self,
		dialer: &Dialer,
		shared: &Weak<Shared>,
		deadline: Duration,
		rtt: Option<Duration>,
	) -> Result<(Session, Welcome), ConnectError> {
		let start = Instant::now();
		let tried = Mutex::new(Vec::new());
		let login = async {
			let hello = Request::Hello {
				version:  wire::VERSION,
				identity: None,
				kind:     ClientKind::Window,
				window:   self.window.lock().clone(),
				fresh:    false,
			}
			.encode();
			let Login { conn, mut send, recv, greeted, service, .. } = self
				.login(dialer, &tried, rtt, Some(hello.as_slice()))
				.await?;
			// Before the welcome reaches the session: what it shows of the
			// host's Tern is this connection's.
			if let Some(state) = shared.upgrade() {
				state.serviced(service.unwrap_or_default());
			}
			if !greeted {
				proto::write_frame(&mut send, &hello)
					.await
					.map_err(ConnectError::unreachable)?;
			}
			let replies = receive(&conn, recv);
			let (frames, written) = write_control(send);
			let histories = Histories::default();
			Ok(Session { conn, frames, written, replies, histories })
		};
		let outcome = tokio::time::timeout(deadline, login).await;
		let mut session = settle(outcome, &tried.lock(), deadline)?;
		let conn = session.conn.clone();
		let watch = Watch::new(conn.streamed(), start, deadline, Instant::now());
		let welcomed = watched(watch, &conn, welcome(&mut session, shared)).await;
		match welcomed {
			Ok(welcome) => {
				if let Some(key) = &welcome.window {
					self.window.lock().clone_from(key);
				}
				Ok((session, welcome))
			},
			Err(error) => {
				// What the host still sends would only slow the next attempt.
				conn.close(0, b"bye");
				Err(error.via(&tried.lock()))
			},
		}
	}

	/// Dials the host — its one way, else racing its ways ([`Self::race`]),
	/// noting in `tried` those dialed, then only the one that answered —
	/// checks its key, says hello and authenticates, writing the daemon's
	/// `hello` frame right behind the proof when there is one
	/// ([`authenticate`]). Direct handshakes start from `rtt` when given.
	async fn login(
		&self,
		dialer: &Dialer,
		tried: &Mutex<Vec<Way>>,
		rtt: Option<Duration>,
		mut hello: Option<&[u8]>,
	) -> Result<Login, ConnectError> {
		let attempt = Attempt {
			tried,
			rtt,
			credentials: tokio::sync::OnceCell::new(),
			interfaces: LazyLock::new(Interfaces::current),
		};
		// One way says hello as 0-RTT data when it can; a race says it on
		// the winner alone, so a pairing secret goes out once.
		let Reached { lane, conn, early, way, tailscale } = match dialer.lanes.len() {
			1 => self.reach(dialer, 0, None, &attempt, true).await?,
			_ => self.race(dialer, &attempt).await?,
		};
		{
			let mut tried = tried.lock();
			tried.clear();
			tried.push(way);
		}
		let lane = &dialer.lanes[lane];
		let credentials = self.keys(&attempt).await?;
		let message = ClientMsg::Hello {
			version: proto::VERSION,
			user: self.spec.user.clone(),
			tailscale,
			keys: credentials.iter().map(Credential::openssh).collect(),
			prior: Identity::from_env().map_or_default(|i| i.hops),
			update: self.update,
			pair: self.pair.lock().clone(),
		};
		let (mut send, mut recv) = greet(&conn, early, &message)
			.await
			.map_err(|e| self.host_error(&lane.seen, e))?;
		let presented = lane.seen.lock().clone();
		*self.seen.lock() = presented;
		let asked = Asked { user: self.spec.user.as_deref(), tailscale, credentials };
		let (identity, service) =
			authenticate(&conn, &mut send, &mut recv, &asked, &mut hello).await?;
		// The host took the code: it is spent.
		self.pair.lock().take();
		Ok(Login { conn, send, recv, identity, service, greeted: hello.is_none() })
	}

	/// The keys to offer in `attempt`, loaded when a way first needs them
	/// ([`Self::credentials`]).
	async fn keys<'a>(&self, attempt: &'a Attempt<'_>) -> Result<&'a [Credential], ConnectError> {
		attempt
			.credentials
			.get_or_try_init(|| self.credentials())
			.await
			.map(Vec::as_slice)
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

	/// Dials lane `index` as far as the host's key, noting its way in the
	/// attempt's `tried`: resolves it (unless `resolved` says where it is
	/// and over which network), checks there is something to log in with
	/// that way, and shakes hands, 0-RTT allowed when `early`
	/// ([`Self::dial`]). A key that is not the host's is
	/// [`ConnectError::UnknownHost`] or [`ConnectError::HostKeyMismatch`];
	/// an unanswered dial names its way.
	async fn reach(
		&self,
		dialer: &Dialer,
		index: usize,
		resolved: Option<Resolved>,
		attempt: &Attempt<'_>,
		early: bool,
	) -> Result<Reached, ConnectError> {
		let lane = &dialer.lanes[index];
		let offers = matches!(self.options.auth, Auth::Auto | Auth::Tailscale);
		let (way, addr, tailscale) = match &lane.leg {
			Leg::Direct(_) => {
				let (addr, network) = if let Some(resolved) = resolved {
					resolved?
				} else {
					let addr = resolve(&lane.spec).await?;
					(addr, offers.then(|| attempt.interfaces.toward(addr)).flatten())
				};
				(Way::Udp(addr), Some(addr), offers && network == Some(Network::Tailscale))
			},
			// Tailscale identities never reach a host over iroh.
			Leg::Iroh(_) if self.options.auth == Auth::Tailscale => {
				return Err(ConnectError::NoCredentials(String::from(
					"a host reached by endpoint id takes SSH keys, not Tailscale identities",
				)));
			},
			Leg::Iroh(_) => {
				let relay = dialer.iroh().await?.relay().map(|u| u.to_string());
				(Way::Iroh { id: lane.spec.host.clone(), relay }, None, false)
			},
		};
		attempt.tried.lock().push(way.clone());
		let credentials = self.keys(attempt).await?;
		if credentials.is_empty() && !tailscale {
			return Err(ConnectError::NoCredentials(String::from(if addr.is_some() {
				"no SSH keys in ssh-agent or ~/.ssh, and the host is not on the tailnet"
			} else {
				"no SSH keys in ssh-agent or ~/.ssh (a host reached by endpoint id takes SSH keys only)"
			})));
		}
		*lane.seen.lock() = None;
		let (conn, early) = self
			.dial(dialer, lane, addr, attempt.rtt, early)
			.await
			.map_err(|e| {
				self
					.host_error(&lane.seen, e)
					.via(std::slice::from_ref(&way))
			})?;
		Ok(Reached { lane: index, conn, early, way, tailscale })
	}

	/// The QUIC handshake over `lane` (to `addr` directly, else over iroh),
	/// with the settings the lane keeps, a direct one's first round trip
	/// guessed at `rtt` when given. With `early`, a resumed session returns
	/// at once with its 0-RTT acceptance to come, so the hello can go as
	/// early data; otherwise it completes, the host's key checked (over
	/// iroh the endpoint id is the key, which iroh checks).
	async fn dial(
		&self,
		dialer: &Dialer,
		lane: &Lane,
		addr: Option<SocketAddr>,
		rtt: Option<Duration>,
		early: bool,
	) -> Result<(Conn, Option<noq::ZeroRttAccepted>), ConnectError> {
		let unreachable = |e: &dyn fmt::Display| ConnectError::unreachable(e);
		match &lane.leg {
			Leg::Direct(config) => {
				let addr = addr.ok_or_else(|| unreachable(&"no address"))?;
				let endpoint = dialer.endpoint(addr.is_ipv6())?;
				let mut config = config.clone();
				if rtt.is_some() {
					config.transport_config(tls::client_transport(self.options.timeout, rtt));
				}
				let mut connecting = endpoint
					.connect_with(config, addr, "tern")
					.map_err(|e| unreachable(&e))?;
				if early {
					match connecting.into_0rtt() {
						Ok((conn, accepted)) => return Ok((Conn::Direct(conn), Some(accepted))),
						Err(full) => connecting = full,
					}
				}
				// Silence until the idle timeout (the options' timeout) is the
				// usual sign of UDP that does not get through.
				let conn = connecting.await.map_err(|e| match e {
					noq::ConnectionError::TimedOut => ConnectError::Unreachable(Unreachable {
						ways:    Vec::new(),
						timeout: Some(self.options.timeout),
						why:     e.to_string(),
					}),
					e => unreachable(&e),
				})?;
				Ok((Conn::Direct(conn), None))
			},
			Leg::Iroh(id) => {
				let client = dialer.iroh().await?;
				let conn = overlay::connect(&client, *id, self.options.timeout)
					.await
					.map_err(|e| unreachable(&e))?;
				Ok((Conn::Iroh(conn), None))
			},
		}
	}

	/// Races the ways (more than one): the spec's at once, the others in
	/// [`order`] once their names resolved, each [`STAGGER`] after the one
	/// before (at once when one fails), each a handshake as far as the
	/// host's key, without early data. The first there wins; the others are
	/// dropped, closing their connections. When every way fails: a key that
	/// is not the host's, else the ways that went unanswered ([`failed`]).
	async fn race(&self, dialer: &Dialer, attempt: &Attempt<'_>) -> Result<Reached, ConnectError> {
		let start = move |seq: usize, index: usize, resolved: Option<Resolved>| {
			Box::pin(async move { (seq, self.reach(dialer, index, resolved, attempt, false).await) })
		};
		let mut running = vec![start(0, 0, None)];
		let mut started = 1;
		let mut ordering = std::pin::pin!(ordered(dialer, attempt));
		let mut queue: Option<std::vec::IntoIter<(usize, Option<Resolved>)>> = None;
		let mut next = std::pin::pin!(tokio::time::sleep(STAGGER));
		let mut failures = Vec::new();
		loop {
			tokio::select! {
				(seq, outcome) = first(&mut running), if !running.is_empty() => match outcome {
					Ok(reached) => {
						tracing::debug!(way = %reached.way, "remote way answered first");
						return Ok(reached);
					},
					Err(error) => {
						tracing::debug!(error = %error, "remote way failed");
						failures.push((seq, error));
						next.as_mut().reset(Instant::now());
					},
				},
				rest = &mut ordering, if queue.is_none() => queue = Some(rest.into_iter()),
				() = &mut next, if queue.as_ref().is_some_and(|rest| !rest.as_slice().is_empty()) => {
					if let Some((index, resolved)) = queue.as_mut().and_then(Iterator::next) {
						running.push(start(started, index, resolved));
						started += 1;
					}
					next.as_mut().reset(Instant::now() + STAGGER);
				},
				else => break,
			}
		}
		failures.sort_by_key(|&(seq, _)| seq);
		Err(failed(failures.into_iter().map(|(_, error)| error).collect()))
	}

	/// A failed handshake as the user should see it, `seen` holding the key
	/// the host presented in it: a host whose key is not pinned is
	/// [`ConnectError::UnknownHost`], one whose key changed
	/// [`ConnectError::HostKeyMismatch`].
	fn host_error(&self, seen: &Mutex<Option<String>>, error: ConnectError) -> ConnectError {
		let Some(got) = seen.lock().take() else {
			return error;
		};
		match &self.key {
			None if self.vouched.contains(&got) => error,
			None => ConnectError::UnknownHost { fingerprint: got },
			Some(expected) if *expected != got => {
				ConnectError::HostKeyMismatch { expected: expected.clone(), got }
			},
			Some(_) => error,
		}
	}
}

/// An attempt's outcome as the user should see it: out of time after
/// `deadline`, and an unanswered one naming the ways it went (`tried`).
fn settle<T>(
	outcome: Result<Result<T, ConnectError>, tokio::time::error::Elapsed>,
	tried: &[Way],
	deadline: Duration,
) -> Result<T, ConnectError> {
	outcome
		.unwrap_or_else(|_| {
			Err(ConnectError::Unreachable(Unreachable {
				ways:    Vec::new(),
				timeout: Some(deadline),
				why:     String::from("timed out"),
			}))
		})
		.map_err(|error| error.via(tried))
}

/// Opens the control stream on `conn` and says `hello` on it: as early data
/// when `early` (a resumed session's 0-RTT acceptance, to come) is given,
/// and again once the host turned that down.
async fn greet(
	conn: &Conn,
	early: Option<noq::ZeroRttAccepted>,
	hello: &ClientMsg,
) -> Result<(SendStream, RecvStream), ConnectError> {
	let unreachable = |e: &dyn fmt::Display| ConnectError::unreachable(e);
	let open = || async move {
		let (mut send, recv) = conn.open_bi().await.map_err(|e| unreachable(&e))?;
		proto::write_msg(&mut send, hello)
			.await
			.map_err(|e| unreachable(&e))?;
		Ok::<_, ConnectError>((send, recv))
	};
	let first = open().await;
	let rejected = match early {
		Some(accepted) => !accepted.await,
		None => false,
	};
	// Rejected 0-RTT data is gone: say hello again.
	if rejected { open().await } else { first }
}

/// The address `spec` names (the first the system resolves it to).
async fn resolve(spec: &HostSpec) -> Result<SocketAddr, ConnectError> {
	tokio::net::lookup_host(spec.authority())
		.await
		.map_err(|e| ConnectError::unreachable(format!("{}: {e}", spec.host)))?
		.next()
		.ok_or_else(|| ConnectError::unreachable(format!("{}: no address", spec.host)))
}

/// The ways after the spec's, in the order this attempt races them
/// ([`order`]): every direct one's name resolved (all at once), with the
/// network the system routes its address over.
async fn ordered(dialer: &Dialer, attempt: &Attempt<'_>) -> Vec<(usize, Option<Resolved>)> {
	let lanes = &dialer.lanes;
	let mut lookups: Vec<_> = (1..lanes.len())
		.filter(|&at| matches!(lanes[at].leg, Leg::Direct(_)))
		.map(|at| Box::pin(async move { (at, resolve(&lanes[at].spec).await) }))
		.collect();
	let mut resolved: Vec<Option<Resolved>> =
		std::iter::repeat_with(|| None).take(lanes.len()).collect();
	while !lookups.is_empty() {
		let (at, addr) = first(&mut lookups).await;
		resolved[at] = Some(addr.map(|addr| (addr, attempt.interfaces.toward(addr))));
	}
	let classes: Vec<Class> = lanes
		.iter()
		.zip(&resolved)
		.map(|(lane, resolved)| match (&lane.leg, resolved) {
			(Leg::Iroh(_), _) => Class::Iroh,
			(Leg::Direct(_), Some(Ok((_, Some(_))))) => Class::Network,
			(Leg::Direct(_), _) => Class::Direct,
		})
		.collect();
	order(&classes)
		.into_iter()
		.skip(1)
		.map(|at| (at, resolved[at].take()))
		.collect()
}

/// The order a race tries ways of `classes` in: the first (the spec's own)
/// first, then those over a private network, over iroh, and any other,
/// each kind in `known_hosts` order.
fn order(classes: &[Class]) -> Vec<usize> {
	let mut order: Vec<usize> = (0..classes.len()).collect();
	if let Some(rest) = order.get_mut(1..) {
		rest.sort_by_key(|&at| classes[at]);
	}
	order
}

/// What a race comes to when every way failed (`failures`, in the order
/// the ways started): a key that is not the host's (the user must act),
/// else the unanswered ways as one, else the first way's failure.
fn failed(mut failures: Vec<ConnectError>) -> ConnectError {
	let mismatch = failures
		.iter()
		.position(|e| matches!(e, ConnectError::HostKeyMismatch { .. }));
	let unknown = || {
		failures
			.iter()
			.position(|e| matches!(e, ConnectError::UnknownHost { .. }))
	};
	if let Some(at) = mismatch.or_else(unknown) {
		return failures.swap_remove(at);
	}
	let mut unanswered = failures.iter().filter_map(|error| match error {
		ConnectError::Unreachable(unreachable) if !unreachable.ways.is_empty() => Some(unreachable),
		_ => None,
	});
	if let Some(lead) = unanswered.next() {
		let mut all = lead.clone();
		for other in unanswered {
			all.ways.extend(other.ways.iter().cloned());
			all.timeout = all.timeout.zip(other.timeout).map(|(a, b)| a.max(b));
		}
		return ConnectError::Unreachable(all);
	}
	failures
		.into_iter()
		.next()
		.unwrap_or_else(|| ConnectError::unreachable("no way to the host"))
}

/// The output of whichever of `futures` is ready first, taken out of them
/// (pending while there are none).
fn first<F: Future + Send>(futures: &mut Vec<Pin<Box<F>>>) -> impl Future<Output = F::Output> {
	std::future::poll_fn(move |cx| {
		let ready =
			futures
				.iter_mut()
				.enumerate()
				.find_map(|(at, future)| match future.as_mut().poll(cx) {
					Poll::Ready(output) => Some((at, output)),
					Poll::Pending => None,
				});
		ready.map_or(Poll::Pending, |(at, output)| {
			futures.remove(at);
			Poll::Ready(output)
		})
	})
}

/// Runs `work`, a handshake past its login on `conn`, while `watch` lets
/// it, the host unheard for at most [`stall_after`] the round trip.
async fn watched<T>(
	mut watch: Watch,
	conn: &Conn,
	work: impl Future<Output = Result<T, ConnectError>> + Send,
) -> Result<T, ConnectError> {
	let mut work = std::pin::pin!(work);
	let mut tick = tokio::time::interval(TICK);
	tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
	loop {
		tokio::select! {
			outcome = &mut work => return outcome,
			_ = tick.tick() => {
				let quiet = stall_after(conn.rtt());
				let checked = watch.check(conn.streamed(), Instant::now(), quiet);
				checked.map_err(ConnectError::unreachable)?;
			},
		}
	}
}

/// Waits out `backoff` before a reconnect attempt; true when the window
/// asked meanwhile (on `retry`: the user's retry, or the app back in front),
/// which ends it.
async fn wait_out(backoff: Duration, retry: &mut mpsc::UnboundedReceiver<Ask>) -> bool {
	tokio::select! {
		() = tokio::time::sleep(backoff) => false,
		Some(_) = retry.recv() => true,
	}
}

/// What [`Link::pump`] ended with.
enum Pumped {
	/// The connection dropped, why.
	Lost(String),
	/// The client left.
	Done,
}

/// What a hello asked for.
struct Asked<'a> {
	/// The user to act as (`None`: the host's default).
	user:        Option<&'a str>,
	/// Whether the Tailscale identity was offered.
	tailscale:   bool,
	/// The keys offered, in order.
	credentials: &'a [Credential],
}

/// Answers the server's challenge until it accepts, returning the identity
/// chain it verified (it comes again, as the daemon records it, in the
/// welcome). A refusal says what was asked and offered, and when it came.
///
/// `hello`, the daemon's hello frame, is taken and written right behind
/// the proof, saving the round trip to [`ServerMsg::Accepted`]: the host
/// challenges once, reads nothing more of the stream before it accepts,
/// and on a refusal closes the connection with the frame unread (a host
/// that accepts a Tailscale identity sends no challenge, and the frame
/// stays for the caller to write).
async fn authenticate(
	conn: &Conn,
	send: &mut SendStream,
	recv: &mut RecvStream,
	asked: &Asked<'_>,
	hello: &mut Option<&[u8]>,
) -> Result<(Identity, Option<Service>), ConnectError> {
	let broken = |e: io::Error| ConnectError::unreachable(e);
	let credentials = asked.credentials;
	// The key challenged and the user it was for.
	let mut challenged: Option<(&Credential, String)> = None;
	loop {
		match proto::read_server(recv)
			.await
			.map_err(ConnectError::answer)?
		{
			ServerMsg::Challenge { nonce, key, user } => {
				let credential = usize::try_from(key)
					.ok()
					.and_then(|k| credentials.get(k))
					.ok_or_else(|| {
						ConnectError::Protocol(String::from("challenged for a key never offered"))
					})?;
				challenged = Some((credential, user.clone()));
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
				if let Some(frame) = hello.take() {
					proto::write_frame(send, frame).await.map_err(broken)?;
				}
			},
			ServerMsg::Accepted { identity, service } => return Ok((identity, service)),
			ServerMsg::UpdateProgress { .. } | ServerMsg::Updated(_) => {
				return Err(ConnectError::Protocol(String::from("update news before the acceptance")));
			},
			ServerMsg::Denied { reason, detail } => {
				let stage = match challenged {
					_ if reason == proto::NO_SESSION => DenialStage::Session {
						user: challenged
							.map(|(_, user)| user)
							.or_else(|| asked.user.map(str::to_owned)),
						why:  Some(detail).filter(|d| !d.is_empty()),
					},
					None => DenialStage::Hello,
					Some((credential, user)) => {
						DenialStage::Proof { key: OfferedKey::of(credential), user }
					},
				};
				return Err(ConnectError::Denied(Box::new(Denial {
					user: asked.user.map(str::to_owned),
					keys: credentials.iter().map(OfferedKey::of).collect(),
					tailscale: asked.tailscale,
					stage,
					reason,
				})));
			},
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

/// Waits for the welcome, applying whatever arrives before it. Pane streams
/// are not ordered with the control stream, so a snapshot may come before
/// the welcome; the rest come after and [`Link::pump`] applies them (each
/// becomes the pane's screen on arrival, a late one included); scrollback
/// waits for its own pane's snapshot ([`Histories`]).
async fn welcome(session: &mut Session, shared: &Weak<Shared>) -> Result<Welcome, ConnectError> {
	let closed = || ConnectError::unreachable("the host closed the connection");
	loop {
		match session.replies.recv().await.ok_or_else(closed)? {
			Reply::Welcome {
				ids,
				layout,
				identity,
				conn,
				build,
				version,
				plugins,
				window,
				room,
				panes: _,
			} => {
				let state = shared.upgrade().ok_or_else(closed)?;
				// Each welcome (a reconnect may reach another build) says
				// what runs there: git sessions and resource ceilings among
				// the rest.
				state.welcomed(conn, version, room);
				return Ok(Welcome { ids, layout, identity, conn, build, version, plugins, window });
			},
			other => {
				let state = shared.upgrade().ok_or_else(closed)?;
				session.histories.pass(other, |r| state.apply(r));
			},
		}
	}
}

#[cfg(all(test, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
	use std::path::Path;

	use stencil_git::{
		GitConfig,
		ops::Op,
		repos::Link as _,
		worker::{Event, Job},
	};

	use super::*;
	use crate::daemon::git::GitRequest;

	/// The git requests the link writes from what its queue holds, in
	/// order, as its pump would on the current connection.
	fn written(rx: &mut mpsc::UnboundedReceiver<Outgoing>, shared: &Arc<Shared>) -> Vec<GitRequest> {
		let weak = Arc::downgrade(shared);
		let mut sent = Vec::new();
		while let Ok(outgoing) = rx.try_recv() {
			let Some(frame) = outgoing.current(&weak) else {
				continue;
			};
			if let Ok(Request::Git { json, .. }) = Request::decode(Bytes::from(frame)) {
				sent.push(serde_json::from_str(&json).expect("git request JSON"));
			}
		}
		sent
	}

	/// Git requests still queued on the link when it drops never reach the
	/// next connection: the mutation reported failed does not run there,
	/// and the reopen's open comes before any job of its engine.
	#[test]
	fn git_requests_queued_before_a_drop_never_reach_the_next_connection() {
		let (tx, mut rx) = mpsc::unbounded_channel();
		let rtt = Arc::new(AtomicU64::new(0));
		let (retry, _) = mpsc::unbounded_channel();
		let shared = Arc::new(Shared::new(Box::new(Remote { tx, rtt, retry })));
		shared.welcomed(0, wire::GIT_LEVEL, None);
		let client = Client::from_shared(Arc::clone(&shared));
		let engine = client
			.git_link("box")
			.open(Path::new("/srv/x"), GitConfig::default());
		let open = engine.submit(Job::Open);
		let op = engine.submit(Job::Op(Op::StageAll));
		let read = engine.submit(Job::HeadMessage);

		// The link drops with all three still queued, then comes back.
		shared.end_pending("the connection dropped");
		let drained = engine.drain();
		assert!(
			matches!(drained[..], [(t, Event::Done { result: Err(_), .. })] if t == op),
			"{drained:?}"
		);
		shared.reopen_gits();
		let sent = written(&mut rx, &shared);
		assert_eq!(sent.len(), 2, "{sent:?}");
		assert!(matches!(sent[0], GitRequest::Open { ticket, .. } if ticket == open), "{sent:?}");
		assert!(
			matches!(sent[1], GitRequest::Job { ticket, job: Job::HeadMessage } if ticket == read),
			"{sent:?}"
		);
	}

	/// A pane's scrollback waits for that pane's own screen, not for a
	/// count of screens another window's new pane can fill up.
	#[test]
	fn scrollback_waits_for_its_own_panes_snapshot() {
		let snapshot = |pane| Reply::Snapshot {
			pane,
			cols: 80,
			rows: 24,
			exited: None,
			keep_open: false,
			screen: Bytes::new(),
		};
		let history =
			|pane, text: &'static str| Reply::History { pane, cols: 80, bytes: Bytes::from(text) };
		let mut histories = Histories::default();
		let mut applied = Vec::new();
		for reply in [
			history(2, "b"),
			history(1, "a"),
			snapshot(1),
			// Another window spawned pane 3 while pane 2's screen is late.
			snapshot(3),
			history(2, "b again"),
			snapshot(2),
			history(1, "a again"),
		] {
			histories.pass(reply, |r| applied.push(r));
		}
		assert_eq!(applied, [
			snapshot(1),
			history(1, "a"),
			snapshot(3),
			snapshot(2),
			history(2, "b"),
			history(2, "b again"),
			history(1, "a again"),
		]);
	}

	/// A welcome trickling in over a slow link goes on long past the
	/// reconnect's deadline; once the host goes quiet, the attempt ends
	/// after the stall window, not before.
	#[test]
	fn a_slow_welcome_goes_on_while_it_arrives_and_ends_once_the_host_goes_quiet() {
		let start = Instant::now();
		let at = |ms: u64| start + Duration::from_millis(ms);
		// Logged in after 1 s of the 4 s.
		let mut watch = Watch::new(10, start, RECONNECT_DEADLINE, at(1_000));
		// A stream frame a second for a minute, checked every tick.
		let mut heard = 10;
		for ms in (1_000..61_000).step_by(250) {
			if ms % 1_000 == 0 {
				heard += 1;
			}
			assert_eq!(watch.check(heard, at(ms), STALL), Ok(()), "at {ms} ms");
		}
		// The last frame came at 60 s.
		assert_eq!(watch.check(heard, at(62_750), STALL), Ok(()));
		assert_eq!(watch.check(heard, at(63_000), STALL), Err(Late::Quiet(STALL)));
	}

	/// A host that sends nothing after the login fails the attempt at its
	/// deadline: quiet longer than the stall window, but the deadline is
	/// the least a welcome is given.
	#[test]
	fn a_host_silent_after_the_login_fails_at_the_deadline() {
		let start = Instant::now();
		let at = |ms: u64| start + Duration::from_millis(ms);
		let mut watch = Watch::new(7, start, RECONNECT_DEADLINE, at(500));
		assert_eq!(watch.check(7, at(3_750), STALL), Ok(()));
		assert_eq!(watch.check(7, at(4_000), STALL), Err(Late::Quiet(STALL)));
	}

	/// A host that never stops trickling still gets a fresh attempt once
	/// the handshake ran for [`WELCOME_MOST`].
	#[test]
	fn a_welcome_that_only_trickles_ends_at_the_cap() {
		let start = Instant::now();
		let mut watch = Watch::new(0, start, RECONNECT_DEADLINE, start);
		let mut elapsed = Duration::ZERO;
		let late = loop {
			elapsed += TICK;
			let heard = u64::try_from(elapsed.as_millis()).expect("millis");
			if let Err(late) = watch.check(heard, start + elapsed, STALL) {
				break late;
			}
		};
		assert_eq!((elapsed, late), (WELCOME_MOST, Late::Slow));
	}

	/// The user's retry starts the count over: after attempts that wait
	/// seconds apart, the next one is the first again and waits for
	/// nothing.
	#[test]
	fn a_retry_starts_the_attempts_over_without_backoff() {
		let mut retries = Retries::default();
		let mut late = 0;
		for _ in 0..6 {
			late = retries.next_attempt();
		}
		assert!(backoff(late) >= Duration::from_secs(1), "attempt {late} waits");
		retries.restart();
		let first = retries.next_attempt();
		assert_eq!((first, backoff(first)), (1, Duration::ZERO));
	}

	/// The user's retry, through the client as the host menus ask, ends
	/// the wait before the next reconnect attempt at once, whatever its
	/// backoff; unasked, the wait runs its course.
	#[test]
	fn a_retry_ends_the_wait_before_the_next_attempt() {
		let (tx, _) = mpsc::unbounded_channel();
		let (retry, mut asked) = mpsc::unbounded_channel();
		let rtt = Arc::new(AtomicU64::new(0));
		let shared = Arc::new(Shared::new(Box::new(Remote { tx, rtt, retry })));
		let client = Client::from_shared(shared);
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_time()
			.build()
			.expect("runtime");
		runtime.block_on(async {
			assert!(!wait_out(Duration::from_millis(10), &mut asked).await);
			client.reconnect();
			let long = wait_out(Duration::from_secs(3600), &mut asked);
			let ended = tokio::time::timeout(Duration::from_secs(30), long)
				.await
				.expect("the retry ends the wait");
			assert!(ended, "the wait ended for the retry");
		});
	}

	/// The app coming back to the front ends the wait before the next
	/// reconnect attempt as a retry does: the network it slept through is
	/// likely back.
	#[test]
	fn the_app_back_in_front_ends_the_wait_before_the_next_attempt() {
		let (tx, _) = mpsc::unbounded_channel();
		let (retry, mut asked) = mpsc::unbounded_channel();
		let rtt = Arc::new(AtomicU64::new(0));
		let shared = Arc::new(Shared::new(Box::new(Remote { tx, rtt, retry })));
		let client = Client::from_shared(shared);
		let runtime = tokio::runtime::Builder::new_current_thread()
			.enable_time()
			.build()
			.expect("runtime");
		runtime.block_on(async {
			client.check_link();
			let long = wait_out(Duration::from_secs(3600), &mut asked);
			let ended = tokio::time::timeout(Duration::from_secs(30), long)
				.await
				.expect("the check ends the wait");
			assert!(ended, "the wait ended for the check");
		});
	}

	/// A race tries the spec's own way first whatever it is, then the ways
	/// over a private network, the iroh way and the rest, each kind in
	/// `known_hosts` order.
	#[test]
	fn a_race_tries_the_spec_then_private_networks_then_iroh_then_the_rest() {
		use Class::{Direct, Iroh, Network};
		assert_eq!(order(&[Direct, Direct, Iroh, Network, Direct, Network]), [0, 3, 5, 2, 1, 4]);
		assert_eq!(order(&[Iroh, Direct, Network]), [0, 2, 1]);
		assert_eq!(order(&[Direct]), [0]);
	}

	/// When every way fails, a key that is not the host's is what the user
	/// must hear; else the ways that went unanswered, named together.
	#[test]
	fn a_race_lost_on_every_way_names_the_wrong_key_or_every_silent_way() {
		let udp = |port: u16| Way::Udp(SocketAddr::from(([100u8, 96, 0, 7], port)));
		let iroh = Way::Iroh { id: String::from("ab12"), relay: None };
		let silent = |way: &Way| {
			ConnectError::Unreachable(Unreachable {
				ways:    vec![way.clone()],
				timeout: Some(Duration::from_secs(4)),
				why:     String::from("timed out"),
			})
		};
		let none = ConnectError::NoCredentials(String::from("no keys"));
		let both = failed(vec![silent(&udp(8376)), none.clone(), silent(&iroh)]);
		assert_eq!(
			both.to_string(),
			"The host did not answer: no answer within 4 s over UDP to 100.96.0.7:8376 nor over iroh \
			 to endpoint ab12 (no relay: direct paths only)"
		);
		let mismatch = ConnectError::HostKeyMismatch {
			expected: String::from("SHA256:a"),
			got:      String::from("SHA256:b"),
		};
		let unknown = ConnectError::UnknownHost { fingerprint: String::from("SHA256:c") };
		assert_eq!(failed(vec![silent(&udp(8376)), unknown, mismatch.clone()]), mismatch);
		assert_eq!(failed(vec![none.clone()]), none, "no way dialed: the first failure");
		// Silence over UDP alone says what UDP needs.
		let udp_only = failed(vec![silent(&udp(8376)), silent(&udp(9000))]).to_string();
		assert!(
			udp_only.contains(" nor over UDP to 100.96.0.7:9000 (UDP ports 8376, 9000 must"),
			"{udp_only}"
		);
	}

	/// A Tern 0.3.0 or older refuses the protobuf hello in JSON: the host
	/// answered, so that is no unreachable host (which setup and the cloud
	/// retry), while an answer cut short is.
	#[tokio::test(flavor = "current_thread")]
	async fn a_json_era_service_answered_and_a_cut_answer_did_not() {
		let mut json = Vec::new();
		proto::write_frame(&mut json, br#"{"type":"denied","reason":"permission denied"}"#)
			.await
			.expect("write");
		let read = proto::read_server(&mut json.as_slice()).await;
		let error = read
			.map_err(ConnectError::answer)
			.expect_err("JSON is no answer");
		assert!(matches!(error, ConnectError::Protocol(_)), "{error:?}");
		let cut = &json[..json.len() - 1];
		let read = proto::read_server(&mut &cut[..]).await;
		let error = read
			.map_err(ConnectError::answer)
			.expect_err("half a frame");
		assert!(matches!(error, ConnectError::Unreachable(_)), "{error:?}");
	}
}
