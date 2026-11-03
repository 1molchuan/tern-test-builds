//! TLS for the QUIC transport: a node's self-signed certificate
//! ([`NodeKey`](crate::NodeKey)), the client's pinning verifier, the
//! transport settings both sides share ([`TlsOpts`]), and the exporter a
//! proof binds to.
//!
//! Clients pin the SHA-256 of the certificate's `SubjectPublicKeyInfo`,
//! shown as `SHA256:<base64>` ([`fingerprint`]); for an Ed25519 key that
//! follows from the node's id
//! ([`NodeId::fingerprint`](crate::NodeId::fingerprint)), so pinning one pins
//! the other.

use std::{io, sync::Arc, time::Duration};

#[cfg(feature = "server")]
use noq::AckFrequencyConfig;
#[cfg(feature = "server")]
use noq::crypto::rustls::QuicServerConfig;
use noq::{
	IdleTimeout, MtuDiscoveryConfig, TransportConfig, VarInt, crypto::rustls::QuicClientConfig,
};
use parking_lot::Mutex;
use rustls::{
	DigitallySignedStruct, SignatureScheme,
	client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
	crypto::CryptoProvider,
	pki_types::{CertificateDer, ServerName, UnixTime},
	server::ParsedCertificate,
};
#[cfg(feature = "server")]
use rustls::{
	DistinguishedName,
	pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer},
	server::danger::{ClientCertVerified, ClientCertVerifier},
};
use sha2::{Digest as _, Sha256};
use stencil_encoding::base64::{Engine as _, STANDARD_NO_PAD};

#[cfg(feature = "server")]
use crate::NodeKey;
use crate::{Conn, NodeId, ProofDomain, id::ED25519_SPKI};

/// How often an idle connection says it is alive (keeps NAT bindings, and
/// gives the client something to hear every second, so silence means a
/// stalled path: see [`live`](crate::live)).
pub const KEEP_ALIVE: Duration = Duration::from_secs(1);
/// The QUIC datagrams a connection buffers for its application
/// ([`crate::direct`]'s candidates datagrams).
const DATAGRAM_BUFFER: usize = 4096;
/// The congestion window a connection starts with, in bytes.
///
/// Big enough
/// that a welcome with several panes' screens goes out in the first round
/// trip instead of trickling out at slow start's pace (the default is
/// about 14 KB). Only the host sends that much at once.
pub const INITIAL_WINDOW: u64 = 64 * 1024;
/// The range a reconnect's first round-trip guess is clamped to.
///
/// The RTT the link last measured ([`client_transport`]): QUIC retries a lost
/// handshake packet after about three of them, so a known short RTT
/// retries in tens of milliseconds rather than after a second. The top is
/// noq's own default guess, for links that measured worse.
pub const INITIAL_RTT: std::ops::RangeInclusive<Duration> =
	Duration::from_millis(10)..=Duration::from_millis(333);
/// The largest UDP payload path MTU discovery probes for by default:
/// noq's own bound, an Ethernet frame's payload less the IPv6 and UDP
/// headers. What the embedding daemon's remote sessions use.
pub const DEFAULT_UDP_PAYLOAD: u16 = 1452;
/// The bound the node runtime probes up to: the largest datagram whose
/// GSO batches still fit one UDP send.
///
/// Paths that carry such datagrams (loopback, a jumbo LAN) send several
/// times fewer packets per byte than at [`DEFAULT_UDP_PAYLOAD`]; on others
/// the probes are lost and the path keeps what it found (probes do not
/// count as congestion).
///
/// Why not a 9000-byte frame's 8952: on Linux noq sends up to
/// [`GSO_SEGMENTS`] datagrams of the path MTU in one GSO send, and Linux
/// refuses a send above [`MAX_UDP_SEND`] bytes whole (`EMSGSIZE`), which
/// noq takes for a too-large MTU probe and swallows. At 8952 a batch of 8
/// or more datagrams (once the congestion window allows it) was lost
/// entire, every time, from a fresh connection's first quarter megabyte on.
/// The bound keeps `GSO_SEGMENTS × payload ≤ MAX_UDP_SEND` (asserted below).
pub const JUMBO_UDP_PAYLOAD: u16 = 6550;
/// The most datagrams noq hands the kernel in one GSO send (noq's private
/// `MAX_TRANSMIT_SEGMENTS`, `noq-1.4.0/src/connection.rs`): with
/// [`MAX_UDP_SEND`], what bounds [`JUMBO_UDP_PAYLOAD`].
pub const GSO_SEGMENTS: usize = 10;
/// The largest payload Linux takes in one UDP send over IPv4: an IP packet's
/// 65,535 bytes less the IPv4 and UDP headers (a GSO send's total counts).
pub const MAX_UDP_SEND: usize = 65_507;
const _: () = assert!(
	GSO_SEGMENTS * JUMBO_UDP_PAYLOAD as usize <= MAX_UDP_SEND,
	"a full GSO batch of jumbo datagrams must fit one UDP send"
);
/// How many ack-eliciting packets a node asks its peer to take per ACK it
/// sends back; QUIC's default is two.
///
/// Every ACK is a datagram the receiver sends and the sender takes in: at a
/// gigabit and a 1452-byte MTU (about 80,000 datagrams a second) one ACK per
/// two packets costs a receiver without UDP receive offload (macOS reads one
/// datagram per system call) one send per two receives, and the sender as many
/// receives. Fewer ACKs leave both more time for the data.
pub const ACK_EVERY: u32 = 10;
/// The longest a node's peer holds an ACK back.
///
/// It applies while fewer than [`ACK_EVERY`] packets came in: noq's timer
/// granularity, the shortest noq peers accept, so the tail of a burst is
/// acknowledged within a millisecond.
pub const ACK_DELAY: Duration = Duration::from_millis(1);
/// How many later packets a node's packet may fall behind before it is
/// called lost; QUIC's default is three.
///
/// Far above what
/// reordering causes, so [`REORDER_TIME`] alone decides, as with Linux
/// TCP's RACK. A Linux sender with a transmit queue per CPU (XPS) and an
/// unconnected UDP socket puts consecutive sends on whichever queue its
/// thread's CPU owns, so they overtake each other by up to a queue's
/// backlog: from such a host to a Mac over a routed gigabit LAN, at QUIC's
/// default of three, 12–13 % of packets were declared lost, two thirds of the
/// congestion events turned out spurious, and every "lost" packet was
/// sent again, capping the transfer near 800 Mbit/s.
pub const REORDER_PACKETS: u32 = 1000;
/// How long, in round trips since it was sent, a node's packet may stay
/// unacknowledged behind acknowledged later ones before it is called lost;
/// QUIC's default is 9/8.
///
/// Two tolerates
/// reordering by up to a round trip, which covers a queue's backlog (its
/// delay is part of the round trip), and is Linux RACK's widest window. A
/// packet really lost is resent at most two round trips after it left.
pub const REORDER_TIME: f32 = 2.0;

/// The QUIC and TLS settings an application fixes for its connections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TlsOpts {
	/// The ALPN protocols offered (client) or accepted (server).
	pub alpns:           Vec<&'static [u8]>,
	/// How long a silent connection lives.
	pub idle:            Duration,
	/// How many bidirectional streams a client may open at once toward a
	/// server.
	pub bidi:            u32,
	/// How many unidirectional streams a client may open at once toward a
	/// server.
	pub uni:             u32,
	/// Whether 0-RTT is accepted (server) and sent (client): only for a
	/// protocol whose first flight is safe to replay.
	pub early_data:      bool,
	/// Whether a server asks its clients for a node certificate
	/// ([`ClientAuth`]); clients ignore it.
	pub client_auth:     ClientAuth,
	/// The largest UDP payload path MTU discovery probes for
	/// ([`DEFAULT_UDP_PAYLOAD`], or [`JUMBO_UDP_PAYLOAD`] for nodes).
	pub max_udp_payload: u16,
	/// The congestion controller the connections run.
	pub congestion:      Congestion,
}

/// The congestion controller a connection runs, starting at
/// [`INITIAL_WINDOW`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Congestion {
	/// Cubic, QUIC's default: grows its window until packets are lost, so
	/// it fills whatever queue sits before the bottleneck. The node
	/// runtime's, for bulk transfers between nodes.
	#[default]
	Cubic,
	/// `BBRv3`: paces at the bottleneck bandwidth it measures and keeps
	/// about a round trip's worth in flight, so queues on the path (a
	/// relay's, a cellular link's) stay short and an interactive packet
	/// does not wait behind bulk. noq marks it experimental. The
	/// embedding daemon's remote sessions'.
	Bbr3,
}

impl Congestion {
	/// The controller's factory, as noq's transport takes it.
	pub fn factory(self) -> Arc<dyn noq::congestion::ControllerFactory + Send + Sync> {
		match self {
			Self::Cubic => congestion(),
			Self::Bbr3 => {
				let mut bbr = noq::congestion::Bbr3Config::default();
				bbr.initial_window(INITIAL_WINDOW);
				Arc::new(bbr)
			},
		}
	}
}

/// Whether a server asks the client for a certificate.
///
/// The embedding
/// daemon's remote sessions pass `Off` (the client proves itself inside
/// the connection), the node runtime `Optional` (a direct peer's
/// certificate names its node; the runtime closes conns without one).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClientAuth {
	/// No certificate is asked for.
	Off,
	/// A certificate is asked for; a client may present none.
	Optional,
	/// A client without a certificate fails the handshake.
	Required,
}

/// `SHA256:<base64>` of a `SubjectPublicKeyInfo`.
pub fn fingerprint(spki: &[u8]) -> String {
	format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(spki)))
}

/// The node whose Ed25519 key `spki` (a DER `SubjectPublicKeyInfo`) is;
/// `None` for any other key.
pub(crate) fn ed25519_key(spki: &[u8]) -> Option<NodeId> {
	spki
		.strip_prefix(&ED25519_SPKI[..])?
		.as_array()
		.copied()
		.map(NodeId)
}

/// `opts`'s ALPNs as rustls takes them.
fn alpns(opts: &TlsOpts) -> Vec<Vec<u8>> {
	opts.alpns.iter().map(|alpn| alpn.to_vec()).collect()
}

/// The crypto provider both sides use.
fn provider() -> Arc<CryptoProvider> {
	Arc::new(rustls::crypto::ring::default_provider())
}

/// Transport settings: keep-alives, the idle timeout that declares a path
/// dead, `opts`' congestion controller ([`TlsOpts::congestion`]) and MTU
/// bound, stream limits (`uni`: how many streams the peer may open toward
/// us at once; `opts`' for a server, [`client_settings`]' for a client),
/// and the paths a connection may add beside its handshake's
/// ([`crate::direct`]: multipath and n0's NAT traversal, negotiated, so a
/// peer without them keeps one path).
pub(crate) fn transport(opts: &TlsOpts, bidi: u32, uni: u32) -> TransportConfig {
	let mut config = TransportConfig::default();
	let mut mtu = MtuDiscoveryConfig::default();
	mtu.upper_bound(opts.max_udp_payload);
	config.mtu_discovery_config(Some(mtu));
	config.keep_alive_interval(Some(KEEP_ALIVE));
	config.max_concurrent_multipath_paths(crate::direct::MAX_PATHS);
	config.max_remote_nat_traversal_addresses(
		u8::try_from(crate::direct::MAX_CANDIDATES).unwrap_or(u8::MAX),
	);
	// No per-path keep-alive or idle timeout by default: a connection on
	// one path lives and dies by the connection's own (as without
	// multipath); `crate::direct` sets them on the paths it adds.
	// Datagrams carry only a dialer's direct candidates (a few hundred
	// bytes), which the acceptor reads now and then.
	config.datagram_receive_buffer_size(Some(DATAGRAM_BUFFER));
	config.congestion_controller_factory(opts.congestion.factory());
	config.max_idle_timeout(IdleTimeout::try_from(opts.idle).ok());
	config.max_concurrent_bidi_streams(VarInt::from_u32(bidi));
	config.max_concurrent_uni_streams(VarInt::from_u32(uni));
	config
}

/// The client's transport settings for `opts` ([`transport`]), its first
/// round trip guessed at `rtt` (clamped to [`INITIAL_RTT`]) when the link
/// measured one before, else at noq's default.
pub fn client_transport(opts: &TlsOpts, rtt: Option<Duration>) -> Arc<TransportConfig> {
	Arc::new(client_settings(opts, rtt))
}

/// [`client_transport`]'s settings, before they are shared: for the node
/// dialer, which tunes them [`for_nodes`].
fn client_settings(opts: &TlsOpts, rtt: Option<Duration>) -> TransportConfig {
	let mut config = transport(opts, 0, 1 << 16);
	if let Some(rtt) = rtt {
		config.initial_rtt(rtt.clamp(*INITIAL_RTT.start(), *INITIAL_RTT.end()));
	}
	config
}

/// `config` as node transports have it, server and dialer alike.
///
/// Loss is
/// detected by time, tolerant of reordering ([`REORDER_PACKETS`],
/// [`REORDER_TIME`]), and the peer is asked (QUIC ACK frequency extension,
/// which noq peers support) for an ACK per [`ACK_EVERY`] packets or after
/// [`ACK_DELAY`], and for no immediate ACK on a packet out of order short
/// of what the loss detection counts (the extension's reordering threshold
/// is the packet threshold less one), so reordering does not multiply
/// ACKs either.
#[cfg(feature = "server")]
pub(crate) fn for_nodes(config: &mut TransportConfig) {
	config.packet_threshold(REORDER_PACKETS);
	config.time_threshold(REORDER_TIME);
	let mut acks = AckFrequencyConfig::default();
	acks.ack_eliciting_threshold(VarInt::from_u32(ACK_EVERY - 1));
	acks.max_ack_delay(Some(ACK_DELAY));
	acks.reordering_threshold(VarInt::from_u32(REORDER_PACKETS - 1));
	config.ack_frequency_config(Some(acks));
}

/// Cubic (QUIC's default) starting at [`INITIAL_WINDOW`]:
/// [`Congestion::Cubic`], and what the iroh endpoint runs.
pub fn congestion() -> Arc<noq::congestion::CubicConfig> {
	let mut cubic = noq::congestion::CubicConfig::default();
	cubic.initial_window(INITIAL_WINDOW);
	Arc::new(cubic)
}

/// The server's QUIC settings.
///
/// Its certificate, TLS 1.3 only, 0-RTT
/// accepted (the handshake's first flight carries only the client's hello;
/// nothing acts on it before the exporter-bound proof) when
/// [`TlsOpts::early_data`] says, the ALPNs and stream credit of `opts`.
///
/// # Errors
/// When rustls rejects the key.
#[cfg(feature = "server")]
pub fn server_config(host: &NodeKey, opts: &TlsOpts) -> io::Result<noq::ServerConfig> {
	let tls_error = |e: rustls::Error| io::Error::other(e.to_string());
	let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(host.key_der().to_vec()));
	let provider = provider();
	let builder = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
		.with_protocol_versions(&[&rustls::version::TLS13])
		.map_err(tls_error)?;
	let builder = match opts.client_auth {
		ClientAuth::Off => builder.with_no_client_auth(),
		ClientAuth::Optional | ClientAuth::Required => {
			builder.with_client_cert_verifier(Arc::new(NodeCertVerifier {
				mandatory: opts.client_auth == ClientAuth::Required,
				provider,
			}))
		},
	};
	let mut tls = builder
		.with_single_cert(vec![host.cert().clone()], key)
		.map_err(tls_error)?;
	tls.alpn_protocols = alpns(opts);
	tls.max_early_data_size = if opts.early_data { u32::MAX } else { 0 };
	let quic = QuicServerConfig::try_from(tls).map_err(|e| io::Error::other(e.to_string()))?;
	let mut config = noq::ServerConfig::with_crypto(Arc::new(quic));
	config.transport_config(Arc::new(transport(opts, opts.bidi, opts.uni)));
	Ok(config)
}

/// Accepts any client certificate over an Ed25519 key (the key is the
/// node's identity: no chain, validity or names are checked) whose holder
/// signs the handshake with that key; installed by [`server_config`] for
/// [`ClientAuth::Optional`] and [`ClientAuth::Required`].
#[cfg(feature = "server")]
#[derive(Debug)]
struct NodeCertVerifier {
	/// Whether a client without a certificate fails the handshake.
	mandatory: bool,
	/// Signature algorithms for the handshake signature.
	provider:  Arc<CryptoProvider>,
}

#[cfg(feature = "server")]
impl ClientCertVerifier for NodeCertVerifier {
	fn client_auth_mandatory(&self) -> bool {
		self.mandatory
	}

	fn root_hint_subjects(&self) -> &[DistinguishedName] {
		&[]
	}

	fn verify_client_cert(
		&self,
		end_entity: &CertificateDer<'_>,
		_intermediates: &[CertificateDer<'_>],
		_now: UnixTime,
	) -> Result<ClientCertVerified, rustls::Error> {
		let cert = ParsedCertificate::try_from(end_entity)?;
		if ed25519_key(cert.subject_public_key_info().as_ref()).is_some() {
			Ok(ClientCertVerified::assertion())
		} else {
			Err(rustls::Error::InvalidCertificate(
				rustls::CertificateError::ApplicationVerificationFailure,
			))
		}
	}

	fn verify_tls12_signature(
		&self,
		_message: &[u8],
		_cert: &CertificateDer<'_>,
		_dss: &DigitallySignedStruct,
	) -> Result<HandshakeSignatureValid, rustls::Error> {
		Err(rustls::Error::General(String::from("QUIC is TLS 1.3 only")))
	}

	fn verify_tls13_signature(
		&self,
		message: &[u8],
		cert: &CertificateDer<'_>,
		dss: &DigitallySignedStruct,
	) -> Result<HandshakeSignatureValid, rustls::Error> {
		rustls::crypto::verify_tls13_signature(
			message,
			cert,
			dss,
			&self.provider.signature_verification_algorithms,
		)
	}

	fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
		vec![SignatureScheme::ED25519]
	}
}

/// A node dialing a node (the node runtime's dialer).
///
/// Presents `key`'s
/// certificate (mTLS, so a direct server learns which node called) and
/// accepts exactly `expect`'s key (`None`: any Ed25519 key, for an explicit
/// dial without an expectation); the Ed25519 key the server presented is
/// left in `seen`. ALPNs, 0-RTT and the idle timeout come from `opts`; the
/// transport is [`client_transport`]'s for `rtt` (the server may open uni
/// streams, such as the runtime's ready stream; keep-alive every
/// [`KEEP_ALIVE`]) tuned for nodes ([`ACK_EVERY`], [`REORDER_PACKETS`],
/// [`REORDER_TIME`]).
///
/// # Errors
/// When rustls rejects the key or cannot build the configuration.
#[cfg(feature = "server")]
pub fn node_client_config(
	key: &NodeKey,
	expect: Option<NodeId>,
	seen: Arc<Mutex<Option<NodeId>>>,
	opts: &TlsOpts,
	rtt: Option<Duration>,
) -> io::Result<noq::ClientConfig> {
	let tls_error = |e: rustls::Error| io::Error::other(e.to_string());
	let provider = provider();
	let verifier = Pinned {
		trusted:      expect.map(|node| vec![node.fingerprint()]),
		seen:         Arc::default(),
		key:          Some(seen),
		ed25519_only: true,
		provider:     Arc::clone(&provider),
	};
	let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.key_der().to_vec()));
	let tls = rustls::ClientConfig::builder_with_provider(provider)
		.with_protocol_versions(&[&rustls::version::TLS13])
		.map_err(tls_error)?
		.dangerous()
		.with_custom_certificate_verifier(Arc::new(verifier))
		.with_client_auth_cert(vec![key.cert().clone()], der)
		.map_err(tls_error)?;
	let mut transport = client_settings(opts, rtt);
	for_nodes(&mut transport);
	finish_client(tls, opts, Arc::new(transport))
}

/// The client's QUIC settings.
///
/// The server must present one of `trusted`
/// (fingerprints; none accepts nothing), and whatever it presented is left
/// in `seen` for the error message. Session tickets are kept, so a
/// reconnect resumes and can send its hello as 0-RTT when
/// [`TlsOpts::early_data`] says. `opts` gives the ALPNs and the idle
/// timeout.
///
/// # Errors
/// When rustls cannot build the configuration.
pub fn client_config(
	trusted: Vec<String>,
	seen: Arc<Mutex<Option<String>>>,
	opts: &TlsOpts,
) -> io::Result<noq::ClientConfig> {
	quic_client(Some(trusted), seen, None, opts)
}

/// A discovery probe's QUIC settings.
///
/// Whatever key the server presents
/// (proven by its handshake signature) completes the handshake and is left
/// in `seen`. A probe sends nothing over the connection; it closes it as
/// soon as it is up.
///
/// # Errors
/// When rustls cannot build the configuration.
pub fn probe_config(
	seen: Arc<Mutex<Option<String>>>,
	opts: &TlsOpts,
) -> io::Result<noq::ClientConfig> {
	quic_client(None, seen, None, opts)
}

/// [`probe_config`] that also leaves the presented key in `key` when it is
/// an Ed25519 one ([`crate::probe`]).
pub(crate) fn probe_key_config(
	key: Arc<Mutex<Option<NodeId>>>,
	opts: &TlsOpts,
) -> io::Result<noq::ClientConfig> {
	quic_client(None, Arc::default(), Some(key), opts)
}

/// [`client_config`] for `trusted` keys, or [`probe_config`] (`None`: any),
/// leaving an Ed25519 key presented in `key` when given.
fn quic_client(
	trusted: Option<Vec<String>>,
	seen: Arc<Mutex<Option<String>>>,
	key: Option<Arc<Mutex<Option<NodeId>>>>,
	opts: &TlsOpts,
) -> io::Result<noq::ClientConfig> {
	let provider = provider();
	let verifier =
		Pinned { trusted, seen, key, ed25519_only: false, provider: Arc::clone(&provider) };
	let tls = rustls::ClientConfig::builder_with_provider(provider)
		.with_protocol_versions(&[&rustls::version::TLS13])
		.map_err(|e| io::Error::other(e.to_string()))?
		.dangerous()
		.with_custom_certificate_verifier(Arc::new(verifier))
		.with_no_client_auth();
	finish_client(tls, opts, client_transport(opts, None))
}

/// `tls` with `opts`'s ALPNs and 0-RTT, as QUIC client settings over
/// `transport`.
fn finish_client(
	mut tls: rustls::ClientConfig,
	opts: &TlsOpts,
	transport: Arc<TransportConfig>,
) -> io::Result<noq::ClientConfig> {
	tls.alpn_protocols = alpns(opts);
	tls.enable_early_data = opts.early_data;
	let quic = QuicClientConfig::try_from(tls).map_err(|e| io::Error::other(e.to_string()))?;
	let mut config = noq::ClientConfig::new(Arc::new(quic));
	config.transport_config(transport);
	Ok(config)
}

/// Accepts exactly the trusted keys (or, for a probe, whichever the server
/// presents); the certificate's other contents (names, validity) mean
/// nothing here.
#[derive(Debug)]
struct Pinned {
	/// The pinned fingerprint, or those vouched for by node ids; `None`
	/// takes any key.
	trusted:      Option<Vec<String>>,
	/// What the server presented.
	seen:         Arc<Mutex<Option<String>>>,
	/// Where the presented key goes when it is Ed25519 (a probe's).
	key:          Option<Arc<Mutex<Option<NodeId>>>>,
	/// Whether a key other than Ed25519 fails the handshake (a node's
	/// dial: a node is its Ed25519 key).
	ed25519_only: bool,
	/// Signature algorithms for the handshake signature.
	provider:     Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
	fn verify_server_cert(
		&self,
		end_entity: &CertificateDer<'_>,
		_intermediates: &[CertificateDer<'_>],
		_server_name: &ServerName<'_>,
		_ocsp_response: &[u8],
		_now: UnixTime,
	) -> Result<ServerCertVerified, rustls::Error> {
		let cert = ParsedCertificate::try_from(end_entity)?;
		let presented = fingerprint(cert.subject_public_key_info().as_ref());
		let trusted = self
			.trusted
			.as_ref()
			.is_none_or(|keys| keys.contains(&presented));
		let node = ed25519_key(cert.subject_public_key_info().as_ref());
		if let Some(key) = &self.key {
			*key.lock() = node;
		}
		*self.seen.lock() = Some(presented);
		if self.ed25519_only && node.is_none() {
			Err(rustls::Error::General(String::from("the host key is not an Ed25519 key")))
		} else if trusted {
			Ok(ServerCertVerified::assertion())
		} else {
			Err(rustls::Error::General(String::from("the host key is not the pinned one")))
		}
	}

	fn verify_tls12_signature(
		&self,
		_message: &[u8],
		_cert: &CertificateDer<'_>,
		_dss: &DigitallySignedStruct,
	) -> Result<HandshakeSignatureValid, rustls::Error> {
		Err(rustls::Error::General(String::from("QUIC is TLS 1.3 only")))
	}

	fn verify_tls13_signature(
		&self,
		message: &[u8],
		cert: &CertificateDer<'_>,
		dss: &DigitallySignedStruct,
	) -> Result<HandshakeSignatureValid, rustls::Error> {
		rustls::crypto::verify_tls13_signature(
			message,
			cert,
			dss,
			&self.provider.signature_verification_algorithms,
		)
	}

	fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
		self
			.provider
			.signature_verification_algorithms
			.supported_schemes()
	}
}

/// 32 bytes both ends of `conn` derive from its TLS secrets (with
/// `domain`'s exporter label) and nobody else can: a proof signs them,
/// binding it to this connection.
///
/// # Errors
/// When the handshake has not completed.
pub fn exporter(conn: &Conn, domain: &ProofDomain) -> io::Result<[u8; 32]> {
	let mut out = [0; 32];
	if !conn.export_keying_material(&mut out, domain.exporter_label, b"") {
		return Err(io::Error::other("no keying material for this connection"));
	}
	Ok(out)
}

// The host key is the service's.
#[cfg(all(test, unix, feature = "server"))]
mod tests {
	use std::net::{Ipv4Addr, SocketAddr};

	use super::*;
	use crate::{KeyFiles, testing::shim::Shim};

	#[test]
	fn seeded_keys_mix_both_inputs_and_keep_existing_keys() {
		let root = tempfile::tempdir().unwrap();
		let first = NodeKey::load_or_create_seeded_random(
			&root.path().join("a"),
			KeyFiles::TERN,
			&[1; 32],
			&[2; 32],
		)
		.unwrap();
		let random_changed = NodeKey::load_or_create_seeded_random(
			&root.path().join("b"),
			KeyFiles::TERN,
			&[1; 32],
			&[3; 32],
		)
		.unwrap();
		let seed_changed = NodeKey::load_or_create_seeded_random(
			&root.path().join("c"),
			KeyFiles::TERN,
			&[4; 32],
			&[2; 32],
		)
		.unwrap();
		assert_ne!(first.fingerprint(), random_changed.fingerprint());
		assert_ne!(first.fingerprint(), seed_changed.fingerprint());
		let kept = NodeKey::load_or_create_seeded_random(
			&root.path().join("a"),
			KeyFiles::TERN,
			&[5; 32],
			&[6; 32],
		)
		.unwrap();
		assert_eq!(first.fingerprint(), kept.fingerprint());
	}

	#[test]
	fn the_host_key_is_made_once_and_kept() {
		let dir = tempfile::tempdir().expect("tmp");
		let first =
			NodeKey::load_or_create(&dir.path().join("etc"), KeyFiles::TERN).expect("created");
		assert!(first.fingerprint().starts_with("SHA256:"));
		let again = NodeKey::load_or_create(&dir.path().join("etc"), KeyFiles::TERN).expect("loaded");
		assert_eq!(first.fingerprint(), again.fingerprint());
		// A lost certificate is re-made over the same key: the pin holds.
		std::fs::remove_file(dir.path().join("etc/host_cert.der")).expect("rm");
		let remade =
			NodeKey::load_or_create(&dir.path().join("etc"), KeyFiles::TERN).expect("remade");
		assert_eq!(first.fingerprint(), remade.fingerprint());
		let mode = std::os::unix::fs::PermissionsExt::mode(
			&std::fs::metadata(dir.path().join("etc/host_key"))
				.expect("key")
				.permissions(),
		);
		assert_eq!(mode & 0o077, 0, "the key is private");
		// The certificate carries the fingerprinted key.
		let cert = ParsedCertificate::try_from(remade.cert()).expect("parses");
		assert_eq!(fingerprint(cert.subject_public_key_info().as_ref()), first.fingerprint());
		// The node's id is the same key: it pins what a connection presents.
		assert_eq!(remade.id().fingerprint(), first.fingerprint());
	}

	/// Settings of a node that asks its clients for their certificate.
	fn node_opts() -> TlsOpts {
		TlsOpts {
			alpns:           vec![b"node".as_slice()],
			idle:            Duration::from_secs(10),
			bidi:            4,
			uni:             4,
			early_data:      true,
			client_auth:     ClientAuth::Optional,
			max_udp_payload: JUMBO_UDP_PAYLOAD,
			congestion:      Congestion::Cubic,
		}
	}

	/// A node with `key` on loopback, asking for client certificates.
	fn serve(key: &NodeKey) -> noq::Endpoint {
		let config = server_config(key, &node_opts()).expect("server config");
		noq::Endpoint::server(config, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("bind")
	}

	/// A dialing endpoint on loopback.
	fn client() -> noq::Endpoint {
		noq::Endpoint::client(SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("client")
	}

	/// The next handshake `server` completes, or why it failed.
	async fn accept(server: &noq::Endpoint) -> Result<Conn, noq::ConnectionError> {
		server
			.accept()
			.await
			.expect("incoming")
			.await
			.map(Conn::from)
	}

	#[tokio::test]
	async fn a_node_certificate_proves_the_client_on_a_direct_connection() {
		let server_key = NodeKey::generate_ephemeral().expect("key");
		let client_key = NodeKey::generate_ephemeral().expect("key");
		let server = serve(&server_key);
		let client = client();
		let seen = Arc::new(Mutex::new(None));
		let config = node_client_config(
			&client_key,
			Some(server_key.id()),
			Arc::clone(&seen),
			&node_opts(),
			None,
		)
		.expect("client config");
		let dialing = client
			.connect_with(config, server.local_addr().expect("addr"), "node")
			.expect("dial");
		let (dialed, accepted) = tokio::join!(dialing, accept(&server));
		let dialed = Conn::from(dialed.expect("dialed"));
		let accepted = accepted.expect("accepted");
		assert_eq!(accepted.peer_node(), Some(client_key.id()));
		assert_eq!(dialed.peer_node(), Some(server_key.id()));
		assert_eq!(*seen.lock(), Some(server_key.id()));
	}

	/// Presents one fixed certificate whatever the server asks.
	#[derive(Debug)]
	struct Spoof(Arc<rustls::sign::CertifiedKey>);

	impl rustls::client::ResolvesClientCert for Spoof {
		fn resolve(
			&self,
			_root_hint_subjects: &[&[u8]],
			_sigschemes: &[SignatureScheme],
		) -> Option<Arc<rustls::sign::CertifiedKey>> {
			Some(Arc::clone(&self.0))
		}

		fn has_certs(&self) -> bool {
			true
		}
	}

	/// A client presenting key A's certificate while holding only key B
	/// cannot sign the handshake for A: the server fails it and never
	/// yields the connection.
	#[tokio::test]
	async fn a_client_certificate_for_another_key_fails_the_handshake() {
		let server_key = NodeKey::generate_ephemeral().expect("key");
		let claimed = NodeKey::generate_ephemeral().expect("key");
		let holder = NodeKey::generate_ephemeral().expect("key");
		let server = serve(&server_key);
		let accepting = server.clone();
		let accepted = tokio::spawn(async move {
			accepting
				.accept()
				.await?
				.await
				.ok()
				.map(|conn| Conn::from(conn).peer_node())
		});
		let signer = rustls::crypto::ring::sign::any_supported_type(&PrivateKeyDer::Pkcs8(
			PrivatePkcs8KeyDer::from(holder.key_der().to_vec()),
		))
		.expect("signer");
		let spoof = rustls::sign::CertifiedKey::new(vec![claimed.cert().clone()], signer);
		let verifier = Pinned {
			trusted:      None,
			seen:         Arc::default(),
			key:          None,
			ed25519_only: false,
			provider:     provider(),
		};
		let tls = rustls::ClientConfig::builder_with_provider(provider())
			.with_protocol_versions(&[&rustls::version::TLS13])
			.expect("tls 1.3")
			.dangerous()
			.with_custom_certificate_verifier(Arc::new(verifier))
			.with_client_cert_resolver(Arc::new(Spoof(Arc::new(spoof))));
		let opts = node_opts();
		let transport = client_transport(&opts, None);
		let config = finish_client(tls, &opts, transport).expect("client config");
		let client = client();
		let dialing = client
			.connect_with(config, server.local_addr().expect("addr"), "node")
			.expect("dial");
		// The client's half of the handshake may finish before the server
		// checks its signature; then the connection dies right after.
		let error = match dialing.await {
			Err(error) => error,
			Ok(conn) => conn.closed().await,
		};
		assert!(
			matches!(
				error,
				noq::ConnectionError::TransportError(_) | noq::ConnectionError::ConnectionClosed(_)
			),
			"{error}"
		);
		assert_eq!(accepted.await.expect("join"), None, "the server yielded no connection");
		println!("MEASURE tls.spoofed_client_rejected=1");
	}

	/// The second connection resumes the first's session (proven by its
	/// 0-RTT ticket); rustls carries the client certificate in the ticket,
	/// so the server still names the client.
	#[tokio::test]
	async fn a_resumed_session_still_names_its_client() {
		let server_key = NodeKey::generate_ephemeral().expect("key");
		let client_key = NodeKey::generate_ephemeral().expect("key");
		let server = serve(&server_key);
		let accepting = server.clone();
		let served = tokio::spawn(async move {
			let mut conns = Vec::new();
			for _ in 0..2 {
				let conn = accept(&accepting).await.expect("accepted");
				let mut ready = conn.open_uni().await.expect("uni");
				ready.write_all(&[1]).await.expect("write");
				ready.finish().expect("finish");
				conns.push(conn);
			}
			conns
		});
		let expect = Some(server_key.id());
		let config = node_client_config(&client_key, expect, Arc::default(), &node_opts(), None)
			.expect("client config");
		let client = client();
		let addr = server.local_addr().expect("addr");
		let first = client
			.connect_with(config.clone(), addr, "node")
			.expect("dial")
			.await
			.expect("first");
		let mut ready = first.accept_uni().await.expect("ready stream");
		assert_eq!(ready.read_to_end(1).await.expect("read"), [1]);
		let connecting = client.connect_with(config, addr, "node").expect("dial");
		let Ok((second, _)) = connecting.into_0rtt() else {
			panic!("the second connection did not resume the first's session");
		};
		let mut ready = second.accept_uni().await.expect("ready stream");
		assert_eq!(ready.read_to_end(1).await.expect("read"), [1]);
		let conns = served.await.expect("join");
		assert_eq!(conns[0].peer_node(), Some(client_key.id()));
		assert_eq!(conns[1].peer_node(), Some(client_key.id()), "the resumed conn is named");
		println!("MEASURE tls.resumed_client_named=1");
	}

	/// `Optional` lets a client without a certificate through, unnamed (the
	/// node runtime closes such conns).
	#[tokio::test]
	async fn an_optional_client_certificate_may_be_absent() {
		let server_key = NodeKey::generate_ephemeral().expect("key");
		let server = serve(&server_key);
		let client = client();
		let config =
			client_config(vec![server_key.fingerprint().to_owned()], Arc::default(), &node_opts())
				.expect("client config");
		let dialing = client
			.connect_with(config, server.local_addr().expect("addr"), "node")
			.expect("dial");
		let (dialed, accepted) = tokio::join!(dialing, accept(&server));
		dialed.expect("dialed");
		assert_eq!(accepted.expect("accepted").peer_node(), None);
	}

	/// A connection runs the controller its options name, on both ends:
	/// once data flowed, `BBRv3` estimates the path's bandwidth and Cubic
	/// makes no estimate; either way the link's stats count what went over.
	#[tokio::test]
	async fn connections_run_the_congestion_controller_their_options_name() {
		const SENT: usize = 256 << 10;
		for congestion in [Congestion::Cubic, Congestion::Bbr3] {
			let opts = TlsOpts { congestion, ..node_opts() };
			let key = NodeKey::generate_ephemeral().expect("key");
			let config = server_config(&key, &opts).expect("server config");
			let server = noq::Endpoint::server(config, SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
				.expect("bind");
			let client = client();
			let config = client_config(vec![key.fingerprint().to_owned()], Arc::default(), &opts)
				.expect("client config");
			let dialing = client
				.connect_with(config, server.local_addr().expect("addr"), "node")
				.expect("dial");
			let (dialed, accepted) = tokio::join!(dialing, accept(&server));
			let dialed = Conn::from(dialed.expect("dialed"));
			let host = accepted.expect("accepted");

			let mut up = dialed.open_uni().await.expect("open");
			up.write_all(&vec![1; SENT]).await.expect("write");
			up.finish().expect("finish");
			let mut down = host.open_uni().await.expect("open");
			down.write_all(&vec![2; SENT]).await.expect("write");
			down.finish().expect("finish");
			let (mut from_client, mut from_host) =
				tokio::try_join!(host.accept_uni(), dialed.accept_uni()).expect("accept");
			let (from_client, from_host) =
				tokio::try_join!(from_client.read_to_end(SENT), from_host.read_to_end(SENT))
					.expect("read");
			assert_eq!((from_client.len(), from_host.len()), (SENT, SENT));
			// Every byte acknowledged, so each sender's controller took the
			// deliveries in.
			tokio::try_join!(up.stopped(), down.stopped()).expect("acknowledged");

			for (end, conn) in [("client", &dialed), ("host", &host)] {
				let stats = conn.link_stats();
				assert!(stats.rtt.is_some(), "{congestion:?} {end}: {stats}");
				assert!(stats.cwnd > 0, "{congestion:?} {end}: {stats}");
				assert!(stats.sent_bytes >= SENT as u64, "{congestion:?} {end}: {stats}");
				assert!(stats.received_bytes >= SENT as u64, "{congestion:?} {end}: {stats}");
				assert_eq!(
					stats.bandwidth.is_some(),
					congestion == Congestion::Bbr3,
					"{congestion:?} {end}: {stats}"
				);
			}
		}
	}

	/// A `BBRv3` connection that trickled (keystrokes, a round trip apart)
	/// keeps its initial window, so a paste after them still leaves in its
	/// first round trips: the trickle is app-limited, and its delivery rates
	/// neither end Startup nor become the path's bandwidth
	/// (`vendor/noq-proto.patch`). Unpatched, the window sank to four packets
	/// paced at the trickle's rate, and a 320 KB paste over a 40 ms round
	/// trip took two seconds instead of a tenth of one.
	#[tokio::test]
	async fn a_bbr3_connection_that_trickled_keeps_its_initial_window() {
		let opts = TlsOpts {
			congestion: Congestion::Bbr3,
			max_udp_payload: DEFAULT_UDP_PAYLOAD,
			..node_opts()
		};
		let key = NodeKey::generate_ephemeral().expect("key");
		let config = server_config(&key, &opts).expect("server config");
		let server =
			noq::Endpoint::server(config, SocketAddr::from((Ipv4Addr::LOCALHOST, 0))).expect("bind");
		let shim = Shim::start(server.local_addr().expect("addr"))
			.await
			.expect("shim");
		shim.set_latency(Duration::from_millis(5));
		let config = client_config(vec![key.fingerprint().to_owned()], Arc::default(), &opts)
			.expect("client config");
		let client = client();
		let dialing = client
			.connect_with(config, shim.addr(), "node")
			.expect("dial");
		let (dialed, accepted) = tokio::join!(dialing, accept(&server));
		let dialed = Conn::from(dialed.expect("dialed"));
		let _host = accepted.expect("accepted");

		let mut keys = dialed.open_uni().await.expect("open");
		for _ in 0..100 {
			keys.write_all(&[b'k'; 16]).await.expect("keystroke");
			tokio::time::sleep(Duration::from_millis(12)).await;
		}
		let stats = dialed.link_stats();
		assert!(stats.cwnd >= INITIAL_WINDOW, "the window after keystrokes: {stats}");
	}
}
