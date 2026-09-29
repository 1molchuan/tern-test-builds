//! TLS for the QUIC transport: the server's host key and self-signed
//! certificate, the client's pinning verifier, the transport settings both
//! sides share, and the exporter the SSH proof binds to.
//!
//! The host key is Ed25519, generated on first run next to its certificate
//! (`host_key`, PKCS#8, mode 0600; `host_cert.der`). Clients pin the SHA-256
//! of the certificate's `SubjectPublicKeyInfo`, shown as `SHA256:<base64>`,
//! so a regenerated certificate over the same key keeps the pin.

#[cfg(all(unix, not(target_os = "ios")))]
use std::{os::unix::fs::OpenOptionsExt as _, path::Path};
use std::{io, sync::Arc, time::Duration};

use base64::Engine as _;
use parking_lot::Mutex;
#[cfg(all(unix, not(target_os = "ios")))]
use quinn::crypto::rustls::QuicServerConfig;
use quinn::{IdleTimeout, TransportConfig, VarInt, crypto::rustls::QuicClientConfig};
#[cfg(all(unix, not(target_os = "ios")))]
use rcgen::PublicKeyData as _;
#[cfg(all(unix, not(target_os = "ios")))]
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{
	DigitallySignedStruct, SignatureScheme,
	client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
	crypto::CryptoProvider,
	pki_types::{CertificateDer, ServerName, UnixTime},
	server::ParsedCertificate,
};
use sha2::{Digest as _, Sha256};

/// The ALPN protocol both sides speak.
pub(super) const ALPN: &[u8] = b"tern";
/// The exporter label the SSH proof binds ([`exporter`]).
const EXPORTER_LABEL: &[u8] = b"EXPORTER-tern-auth";
/// How often an idle connection says it is alive (keeps NAT bindings and
/// notices a dead path).
const KEEP_ALIVE: Duration = Duration::from_secs(2);

/// The server's identity: its key and certificate (the service side, which
/// iOS never runs).
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) struct HostKey {
	/// PKCS#8 DER of the Ed25519 key.
	key:         Vec<u8>,
	/// The self-signed certificate.
	cert:        CertificateDer<'static>,
	/// `SHA256:…` of the public key.
	fingerprint: String,
}

#[cfg(all(unix, not(target_os = "ios")))]
impl HostKey {
	/// The host key in `dir`, generated (with its directory) on first run.
	///
	/// # Errors
	/// When the files cannot be read or written, or hold no Ed25519 key.
	pub(super) fn load_or_create(dir: &Path) -> io::Result<Self> {
		let key_path = dir.join("host_key");
		let cert_path = dir.join("host_cert.der");
		let bad = |e: rcgen::Error| io::Error::new(io::ErrorKind::InvalidData, e.to_string());
		let key = match std::fs::read(&key_path) {
			Ok(der) => rcgen::KeyPair::try_from(der.as_slice()).map_err(bad)?,
			Err(error) if error.kind() == io::ErrorKind::NotFound => {
				let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(bad)?;
				std::fs::create_dir_all(dir)?;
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
		let fingerprint = fingerprint(&key.subject_public_key_info());
		Ok(Self { key: key.serialize_der(), cert, fingerprint })
	}

	/// `SHA256:…` of the public key: what clients pin.
	pub(super) fn fingerprint(&self) -> &str {
		&self.fingerprint
	}
}

/// Writes `bytes` to a new file only its owner can read.
#[cfg(all(unix, not(target_os = "ios")))]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
	use std::io::Write as _;
	let mut file = std::fs::OpenOptions::new()
		.write(true)
		.create_new(true)
		.mode(0o600)
		.open(path)?;
	file.write_all(bytes)
}

/// `SHA256:<base64>` of a `SubjectPublicKeyInfo`.
pub(super) fn fingerprint(spki: &[u8]) -> String {
	format!(
		"SHA256:{}",
		base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(spki))
	)
}

/// The crypto provider both sides use.
fn provider() -> Arc<CryptoProvider> {
	Arc::new(rustls::crypto::ring::default_provider())
}

/// Transport settings: keep-alives, the idle timeout that declares a path
/// dead, and stream limits (`uni`: how many streams the peer may open
/// toward us at once).
fn transport(idle: Duration, bidi: u32, uni: u32) -> Arc<TransportConfig> {
	let mut config = TransportConfig::default();
	config.keep_alive_interval(Some(KEEP_ALIVE));
	config.max_idle_timeout(IdleTimeout::try_from(idle).ok());
	config.max_concurrent_bidi_streams(VarInt::from_u32(bidi));
	config.max_concurrent_uni_streams(VarInt::from_u32(uni));
	Arc::new(config)
}

/// The server's QUIC settings: its certificate, TLS 1.3 only, 0-RTT
/// accepted (the handshake's first flight carries only the client's hello;
/// nothing acts on it before the exporter-bound proof), one control stream
/// per client.
///
/// # Errors
/// When rustls rejects the key.
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) fn server_config(host: &HostKey, idle: Duration) -> io::Result<quinn::ServerConfig> {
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
	let mut config = quinn::ServerConfig::with_crypto(Arc::new(quic));
	config.transport_config(transport(idle, 2, 0));
	Ok(config)
}

/// The client's QUIC settings: the server must present `expected` (a
/// pinned fingerprint; `None` accepts nothing), and whatever it presented is
/// left in `seen` for the error message. Session tickets are kept, so a
/// reconnect resumes and can send its hello as 0-RTT.
///
/// # Errors
/// When rustls cannot build the configuration.
pub(super) fn client_config(
	expected: Option<String>,
	seen: Arc<Mutex<Option<String>>>,
	idle: Duration,
) -> io::Result<quinn::ClientConfig> {
	let provider = provider();
	let verifier = Pinned { expected, seen, provider: Arc::clone(&provider) };
	let mut tls = rustls::ClientConfig::builder_with_provider(provider)
		.with_protocol_versions(&[&rustls::version::TLS13])
		.map_err(|e| io::Error::other(e.to_string()))?
		.dangerous()
		.with_custom_certificate_verifier(Arc::new(verifier))
		.with_no_client_auth();
	tls.alpn_protocols = vec![ALPN.to_vec()];
	tls.enable_early_data = true;
	let quic = QuicClientConfig::try_from(tls).map_err(|e| io::Error::other(e.to_string()))?;
	let mut config = quinn::ClientConfig::new(Arc::new(quic));
	config.transport_config(transport(idle, 0, 1 << 16));
	Ok(config)
}

/// Accepts exactly the pinned key; the certificate's other contents (names,
/// validity) mean nothing here.
#[derive(Debug)]
struct Pinned {
	/// The pinned fingerprint.
	expected: Option<String>,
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
		let trusted = self.expected.as_deref() == Some(presented.as_str());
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
pub(super) fn exporter(conn: &quinn::Connection) -> io::Result<[u8; 32]> {
	let mut out = [0; 32];
	conn
		.export_keying_material(&mut out, EXPORTER_LABEL, b"")
		.map_err(|_| io::Error::other("no keying material for this connection"))?;
	Ok(out)
}

// The host key is the service's.
#[cfg(all(test, unix, not(target_os = "ios")))]
mod tests {
	use super::*;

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
	}
}
