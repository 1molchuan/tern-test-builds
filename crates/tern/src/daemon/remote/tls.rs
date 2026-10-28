//! TLS for the QUIC transport: the server's host key and self-signed
//! certificate, the client's pinning verifier, the transport settings both
//! sides share, and the exporter the SSH proof binds to.
//!
//! The host key is Ed25519, generated on first run next to its certificate
//! (`host_key`, PKCS#8, mode 0600; `host_cert.der`) in the service's state
//! directory (`serve::state_dir`: `/etc/tern`, Tern's config directory for
//! `--user`, or `--state-dir`, which must survive reboots: a new key is a
//! new host to every client). Clients pin the SHA-256
//! of the certificate's `SubjectPublicKeyInfo`, shown as `SHA256:<base64>`,
//! so a regenerated certificate over the same key keeps the pin.
//!
//! The same key is the host's iroh identity: its 32-byte seed is the iroh
//! `SecretKey`, its public key the `EndpointId`, so a fingerprint follows
//! from an endpoint id ([`endpoint_fingerprint`]) and pinning one pins the
//! other.

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use std::path::Path;
use std::{io, sync::Arc, time::Duration};

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use noq::crypto::rustls::QuicServerConfig;
use noq::{IdleTimeout, TransportConfig, VarInt, crypto::rustls::QuicClientConfig};
use parking_lot::Mutex;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use rcgen::PublicKeyData as _;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{
	DigitallySignedStruct, SignatureScheme,
	client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
	crypto::CryptoProvider,
	pki_types::{CertificateDer, ServerName, UnixTime},
	server::ParsedCertificate,
};
use sha2::{Digest as _, Sha256};
use stencil_encoding::base64::{Engine as _, STANDARD_NO_PAD};

use super::conn::Conn;

/// The ALPN protocol both sides speak.
pub(super) const ALPN: &[u8] = b"tern";
/// The exporter label the SSH proof binds ([`exporter`]).
const EXPORTER_LABEL: &[u8] = b"EXPORTER-tern-auth";
/// How often an idle connection says it is alive (keeps NAT bindings, and
/// gives the client something to hear every second, so silence means a
/// stalled path: see `client::Link::pump`).
pub(super) const KEEP_ALIVE: Duration = Duration::from_secs(1);
/// The congestion window a connection starts with, in bytes: big enough
/// that a welcome with several panes' screens goes out in the first round
/// trip instead of trickling out at slow start's pace (the default is
/// about 14 KB). Only the host sends that much at once.
pub(super) const INITIAL_WINDOW: u64 = 64 * 1024;
/// The range a reconnect's first round-trip guess is clamped to (the RTT
/// the link last measured; [`client_transport`]): QUIC retries a lost
/// handshake packet after about three of them, so a known short RTT
/// retries in tens of milliseconds rather than after a second. The top is
/// noq's own default guess, for links that measured worse.
pub(super) const INITIAL_RTT: std::ops::RangeInclusive<Duration> =
	Duration::from_millis(10)..=Duration::from_millis(333);
/// The DER of an Ed25519 `SubjectPublicKeyInfo` before its 32 key bytes
/// (RFC 8410).
const ED25519_SPKI: [u8; 12] =
	[0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];
/// The DER of an Ed25519 PKCS#8 key from its algorithm to its seed: the
/// algorithm identifier, then the private key's octet string holding the
/// 32-byte seed's (RFC 8410; v1 and v2 documents alike).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
const ED25519_PKCS8_SEED: [u8; 11] =
	[0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];

/// The server's identity: its key and certificate (the service side, which
/// iOS never runs).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) struct HostKey {
	/// PKCS#8 DER of the Ed25519 key.
	key:         Vec<u8>,
	/// The self-signed certificate.
	cert:        CertificateDer<'static>,
	/// `SHA256:…` of the public key.
	fingerprint: String,
	/// The Ed25519 seed (the iroh secret key).
	seed:        [u8; 32],
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
impl HostKey {
	/// The host key in `dir`, generated (with its directory) on first run.
	///
	/// # Errors
	/// When the files cannot be read or written, or hold no Ed25519 key.
	pub(super) fn load_or_create(dir: &Path) -> io::Result<Self> {
		Self::load_or_create_with_seed(dir, None)
	}

	/// Loads an existing identity, or mixes fresh OS randomness with a boot
	/// seed (a cloud machine's, which runs Unix).
	#[cfg(unix)]
	pub(super) fn load_or_create_seeded(dir: &Path, seed: &[u8; 32]) -> io::Result<Self> {
		match std::fs::metadata(dir.join("host_key")) {
			Ok(_) => return Self::load_or_create(dir),
			Err(error) if error.kind() == io::ErrorKind::NotFound => {},
			Err(error) => return Err(error),
		}
		let mut random = [0; 32];
		getrandom::fill(&mut random).map_err(io::Error::other)?;
		Self::load_or_create_seeded_random(dir, seed, &random)
	}

	#[cfg(unix)]
	fn load_or_create_seeded_random(
		dir: &Path,
		seed: &[u8; 32],
		random: &[u8; 32],
	) -> io::Result<Self> {
		// No workspace HKDF dependency: SHA-256 mixes the independent inputs.
		let mut hash = Sha256::new();
		hash.update(random);
		hash.update(seed);
		Self::load_or_create_with_seed(dir, Some(hash.finalize().into()))
	}

	fn load_or_create_with_seed(dir: &Path, new_seed: Option<[u8; 32]>) -> io::Result<Self> {
		let _span = tracing::debug_span!("host_key_load", path = %dir.display()).entered();
		let key_path = dir.join("host_key");
		let cert_path = dir.join("host_cert.der");
		let bad = |e: rcgen::Error| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
		let key = match std::fs::read(&key_path) {
			Ok(der) => rcgen::KeyPair::try_from(der.as_slice()).map_err(bad)?,
			Err(error) if error.kind() == io::ErrorKind::NotFound => {
				let key = if let Some(seed) = new_seed {
					let mut der = vec![0x30, 0x2e, 0x02, 0x01, 0x00];
					der.extend_from_slice(&ED25519_PKCS8_SEED);
					der.extend_from_slice(&seed);
					rcgen::KeyPair::try_from(der.as_slice()).map_err(bad)?
				} else {
					rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(bad)?
				};
				// Private whatever the umask: in user mode it is Tern's
				// config directory, where the session daemon's socket goes.
				stencil_platform::fs::private_dirs()
					.recursive(true)
					.create(dir)?;
				write_private(&key_path, &key.serialize_der())?;
				let _ = std::fs::remove_file(&cert_path);
				key
			},
			Err(error) => return Err(error),
		};
		let cert = if let Ok(der) = std::fs::read(&cert_path) {
			CertificateDer::from(der)
		} else {
			let params = rcgen::CertificateParams::new(vec![String::from("tern")]).map_err(bad)?;
			let cert = params.self_signed(&key).map_err(bad)?.der().clone();
			std::fs::write(&cert_path, cert.as_ref())?;
			cert
		};
		let spki = key.subject_public_key_info();
		let fingerprint = fingerprint(&spki);
		let der = key.serialize_der();
		let seed = seed(&der)
			.filter(|seed| {
				let public = iroh::SecretKey::from_bytes(seed).public();
				spki.strip_prefix(&ED25519_SPKI[..]) == Some(public.as_bytes().as_slice())
			})
			.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "not an Ed25519 key"))?;
		Ok(Self { key: der, cert, fingerprint, seed })
	}

	/// `SHA256:…` of the public key: what clients pin.
	pub(super) fn fingerprint(&self) -> &str {
		&self.fingerprint
	}

	/// The key as the iroh endpoint's secret key.
	pub(super) fn secret_key(&self) -> iroh::SecretKey {
		iroh::SecretKey::from_bytes(&self.seed)
	}
}

/// The 32-byte seed in the DER of an Ed25519 PKCS#8 key.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn seed(der: &[u8]) -> Option<[u8; 32]> {
	let at = der
		.windows(ED25519_PKCS8_SEED.len())
		.position(|w| w == ED25519_PKCS8_SEED)?
		+ ED25519_PKCS8_SEED.len();
	der.get(at..at + 32)?.try_into().ok()
}

/// `SHA256:…` of the host key whose public half is endpoint id `id`: the
/// fingerprint a host reached by that id presents when reached directly.
pub(super) fn endpoint_fingerprint(id: &[u8; 32]) -> String {
	let mut spki = ED25519_SPKI.to_vec();
	spki.extend_from_slice(id);
	fingerprint(&spki)
}

/// Writes `bytes` to a new file only its owner can read.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
	use std::io::Write as _;
	let mut file = stencil_platform::fs::private_files()
		.write(true)
		.create_new(true)
		.open(path)?;
	file.write_all(bytes)
}

/// `SHA256:<base64>` of a `SubjectPublicKeyInfo`.
pub(super) fn fingerprint(spki: &[u8]) -> String {
	format!("SHA256:{}", STANDARD_NO_PAD.encode(Sha256::digest(spki)))
}

/// The crypto provider both sides use.
fn provider() -> Arc<CryptoProvider> {
	Arc::new(rustls::crypto::ring::default_provider())
}

/// Transport settings: keep-alives, the idle timeout that declares a path
/// dead, the [`INITIAL_WINDOW`], and stream limits (`uni`: how many streams
/// the peer may open toward us at once). iroh connections get the same
/// through [`super::overlay::transport`].
fn transport(idle: Duration, bidi: u32, uni: u32) -> TransportConfig {
	let mut config = TransportConfig::default();
	config.keep_alive_interval(Some(KEEP_ALIVE));
	config.congestion_controller_factory(congestion());
	config.max_idle_timeout(IdleTimeout::try_from(idle).ok());
	config.max_concurrent_bidi_streams(VarInt::from_u32(bidi));
	config.max_concurrent_uni_streams(VarInt::from_u32(uni));
	config
}

/// The client's transport settings ([`transport`]), its first round trip
/// guessed at `rtt` (clamped to [`INITIAL_RTT`]) when the link measured
/// one before, else at noq's default.
pub(super) fn client_transport(idle: Duration, rtt: Option<Duration>) -> Arc<TransportConfig> {
	let mut config = transport(idle, 0, 1 << 16);
	if let Some(rtt) = rtt {
		config.initial_rtt(rtt.clamp(*INITIAL_RTT.start(), *INITIAL_RTT.end()));
	}
	Arc::new(config)
}

/// Cubic (QUIC's default) starting at [`INITIAL_WINDOW`].
pub(super) fn congestion() -> Arc<noq::congestion::CubicConfig> {
	let mut cubic = noq::congestion::CubicConfig::default();
	cubic.initial_window(INITIAL_WINDOW);
	Arc::new(cubic)
}

/// The server's QUIC settings: its certificate, TLS 1.3 only, 0-RTT
/// accepted (the handshake's first flight carries only the client's hello;
/// nothing acts on it before the exporter-bound proof), one control stream
/// per client.
///
/// # Errors
/// When rustls rejects the key.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) fn server_config(host: &HostKey, idle: Duration) -> io::Result<noq::ServerConfig> {
	let tls_error = |e: rustls::Error| io::Error::other(e.to_string());
	let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(host.key.clone()));
	let mut tls = rustls::ServerConfig::builder_with_provider(provider())
		.with_protocol_versions(&[&rustls::version::TLS13])
		.map_err(tls_error)?
		.with_no_client_auth()
		.with_single_cert(vec![host.cert.clone()], key)
		.map_err(tls_error)?;
	tls.alpn_protocols = vec![ALPN.to_vec()];
	tls.max_early_data_size = u32::MAX;
	let quic = QuicServerConfig::try_from(tls).map_err(|e| io::Error::other(e.to_string()))?;
	let mut config = noq::ServerConfig::with_crypto(Arc::new(quic));
	config.transport_config(Arc::new(transport(idle, 2, 0)));
	Ok(config)
}

/// The client's QUIC settings: the server must present one of `trusted`
/// (fingerprints; none accepts nothing), and whatever it presented is left
/// in `seen` for the error message. Session tickets are kept, so a
/// reconnect resumes and can send its hello as 0-RTT.
///
/// # Errors
/// When rustls cannot build the configuration.
pub(super) fn client_config(
	trusted: Vec<String>,
	seen: Arc<Mutex<Option<String>>>,
	idle: Duration,
) -> io::Result<noq::ClientConfig> {
	quic_client(Some(trusted), seen, idle)
}

/// A discovery probe's QUIC settings: whatever key the server presents
/// (proven by its handshake signature) completes the handshake and is left
/// in `seen`. A probe sends nothing over the connection; it closes it as
/// soon as it is up.
///
/// # Errors
/// When rustls cannot build the configuration.
pub(super) fn probe_config(
	seen: Arc<Mutex<Option<String>>>,
	idle: Duration,
) -> io::Result<noq::ClientConfig> {
	quic_client(None, seen, idle)
}

/// [`client_config`] for `trusted` keys, or [`probe_config`] (`None`: any).
fn quic_client(
	trusted: Option<Vec<String>>,
	seen: Arc<Mutex<Option<String>>>,
	idle: Duration,
) -> io::Result<noq::ClientConfig> {
	let provider = provider();
	let verifier = Pinned { trusted, seen, provider: Arc::clone(&provider) };
	let mut tls = rustls::ClientConfig::builder_with_provider(provider)
		.with_protocol_versions(&[&rustls::version::TLS13])
		.map_err(|e| io::Error::other(e.to_string()))?
		.dangerous()
		.with_custom_certificate_verifier(Arc::new(verifier))
		.with_no_client_auth();
	tls.alpn_protocols = vec![ALPN.to_vec()];
	tls.enable_early_data = true;
	let quic = QuicClientConfig::try_from(tls).map_err(|e| io::Error::other(e.to_string()))?;
	let mut config = noq::ClientConfig::new(Arc::new(quic));
	config.transport_config(client_transport(idle, None));
	Ok(config)
}

/// Accepts exactly the trusted keys (or, for a probe, whichever the server
/// presents); the certificate's other contents (names, validity) mean
/// nothing here.
#[derive(Debug)]
struct Pinned {
	/// The pinned fingerprint, or those vouched for by endpoint ids; `None`
	/// takes any key.
	trusted:  Option<Vec<String>>,
	/// What the server presented.
	seen:     Arc<Mutex<Option<String>>>,
	/// Signature algorithms for the handshake signature.
	provider: Arc<CryptoProvider>,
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
		*self.seen.lock() = Some(presented);
		if trusted {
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

/// 32 bytes both ends of `conn` derive from its TLS secrets and nobody else
/// can: the SSH proof signs them, binding it to this connection.
///
/// # Errors
/// When the handshake has not completed.
pub(super) fn exporter(conn: &Conn) -> io::Result<[u8; 32]> {
	let mut out = [0; 32];
	if !conn.export_keying_material(&mut out, EXPORTER_LABEL, b"") {
		return Err(io::Error::other("no keying material for this connection"));
	}
	Ok(out)
}

// The host key is the service's.
#[cfg(all(test, unix, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
	use super::*;

	#[test]
	fn seeded_keys_mix_both_inputs_and_keep_existing_keys() {
		let root = tempfile::tempdir().unwrap();
		let first =
			HostKey::load_or_create_seeded_random(&root.path().join("a"), &[1; 32], &[2; 32]).unwrap();
		let random_changed =
			HostKey::load_or_create_seeded_random(&root.path().join("b"), &[1; 32], &[3; 32]).unwrap();
		let seed_changed =
			HostKey::load_or_create_seeded_random(&root.path().join("c"), &[4; 32], &[2; 32]).unwrap();
		assert_ne!(first.fingerprint(), random_changed.fingerprint());
		assert_ne!(first.fingerprint(), seed_changed.fingerprint());
		let kept =
			HostKey::load_or_create_seeded_random(&root.path().join("a"), &[5; 32], &[6; 32]).unwrap();
		assert_eq!(first.fingerprint(), kept.fingerprint());
	}

	#[test]
	fn the_host_key_is_made_once_and_kept() {
		let dir = tempfile::tempdir().expect("tmp");
		let first = HostKey::load_or_create(&dir.path().join("etc")).expect("created");
		assert!(first.fingerprint().starts_with("SHA256:"));
		let again = HostKey::load_or_create(&dir.path().join("etc")).expect("loaded");
		assert_eq!(first.fingerprint(), again.fingerprint());
		// A lost certificate is re-made over the same key: the pin holds.
		std::fs::remove_file(dir.path().join("etc/host_cert.der")).expect("rm");
		let remade = HostKey::load_or_create(&dir.path().join("etc")).expect("remade");
		assert_eq!(first.fingerprint(), remade.fingerprint());
		let mode = std::os::unix::fs::PermissionsExt::mode(
			&std::fs::metadata(dir.path().join("etc/host_key"))
				.expect("key")
				.permissions(),
		);
		assert_eq!(mode & 0o077, 0, "the key is private");
		// The certificate carries the fingerprinted key.
		let cert = ParsedCertificate::try_from(&remade.cert).expect("parses");
		assert_eq!(fingerprint(cert.subject_public_key_info().as_ref()), first.fingerprint);
		// The iroh identity is the same key: its endpoint id pins what a
		// direct connection presents.
		let id = remade.secret_key().public();
		assert_eq!(endpoint_fingerprint(id.as_bytes()), first.fingerprint);
	}
}
