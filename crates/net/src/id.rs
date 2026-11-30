//! Who a node is: [`NodeId`], its Ed25519 public key, which is what its TLS
//! certificate carries and what it proves to its relay.
//!
//! One key names a node on every way to it: a dial, direct or through the
//! relay, expects a certificate whose public key is the id, so the
//! [`NodeId::fingerprint`] a dialer pins is fixed by the id alone.

use std::{fmt, str::FromStr};
#[cfg(feature = "server")]
use std::{io, path::Path};

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest as _, Sha256};
use stencil_encoding::{
	base32,
	base64::{Engine as _, STANDARD_NO_PAD},
	hex,
};
use stencil_i18n::tr;

/// The DER of an Ed25519 `SubjectPublicKeyInfo` up to its 32-byte key
/// (RFC 8410): what a certificate's public key hashes over.
pub const ED25519_SPKI: [u8; 12] =
	[0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00];

/// A node: its Ed25519 public key.
///
/// Every connection a node runtime hands out names its peer by a `NodeId`
/// the TLS handshake proved. Membership, grants and pins are sets of ids.
///
/// Text: [`Display`](fmt::Display) writes 64 lowercase hex digits;
/// [`FromStr`] (and [`NodeId::parse`]) also reads them in upper case and
/// reads the 52-character base32 form ([`NodeId::to_base32`]).
///
/// Serde: the hex text in human-readable formats (JSON, TOML), the 32 bytes
/// as a byte string in binary ones (postcard, CBOR, bincode). Text is
/// checked to be a key; bytes are taken as they are, since a binary record
/// comes from a node that already holds the id.
///
/// The bytes are public so that ids can be made and compared freely (a
/// simulation's `NodeId([1; 32])`); such an id need not be a curve point,
/// and no handshake ever proves it.
///
/// # Example
/// ```
/// use stencil_net::NodeId;
///
/// let hex = format!("58{}", "66".repeat(31));
/// let id: NodeId = hex.parse()?;
/// assert_eq!(id.to_string(), hex);
/// assert_eq!(id.short(), "5866666666");
/// assert_eq!(NodeId::parse(&id.to_base32())?, id);
/// # Ok::<(), stencil_net::ParseNodeIdError>(())
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub [u8; 32]);

impl NodeId {
	/// The id `text` names: 64 hex digits (either case) or 52 base32
	/// characters (either case, no padding), checked to be an Ed25519
	/// public key.
	///
	/// # Errors
	/// [`ParseNodeIdError::Malformed`] when `text` is neither form;
	/// [`ParseNodeIdError::NotAKey`] when its 32 bytes are no point on the
	/// curve (a typo in an id usually is not one).
	pub fn parse(text: &str) -> Result<Self, ParseNodeIdError> {
		let bytes = hex::decode_array(text.as_bytes())
			.or_else(|| base32::decode_array(text.as_bytes()))
			.ok_or(ParseNodeIdError::Malformed)?;
		ed25519_dalek::VerifyingKey::from_bytes(&bytes).map_err(ParseNodeIdError::NotAKey)?;
		Ok(Self(bytes))
	}

	/// `SHA256:<base64>` of the id's Ed25519 `SubjectPublicKeyInfo`: what
	/// the node's TLS certificate hashes to, so what a dialer pins for it
	/// and `known_hosts`-style files store.
	pub fn fingerprint(&self) -> String {
		let digest = Sha256::new()
			.chain_update(ED25519_SPKI)
			.chain_update(self.0)
			.finalize();
		format!("SHA256:{}", STANDARD_NO_PAD.encode(digest))
	}

	/// Its first ten hex digits, to name the node in logs and messages.
	pub fn short(&self) -> String {
		let mut out = String::with_capacity(10);
		hex::encode_into(&self.0[..5], &mut out);
		out
	}

	/// The 52-character lowercase base32 form: shorter than hex, for QR
	/// codes and links.
	pub fn to_base32(&self) -> String {
		base32::encode(&self.0)
	}

	/// Whether the 32 bytes are an Ed25519 public key (a point on the
	/// curve): what [`NodeId::parse`] checks, for ids that arrive as bytes
	/// (a host spec's, a pairing link's).
	pub fn is_key(&self) -> bool {
		ed25519_dalek::VerifyingKey::from_bytes(&self.0).is_ok()
	}

	/// The node an Ed25519 `seed` is (its public key): for fixtures and
	/// screenshots that need a fixed, valid id without a key file.
	pub fn from_seed(seed: &[u8; 32]) -> Self {
		Self(
			ed25519_dalek::SigningKey::from_bytes(seed)
				.verifying_key()
				.to_bytes(),
		)
	}
}

impl fmt::Display for NodeId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		for byte in self.0 {
			write!(f, "{byte:02x}")?;
		}
		Ok(())
	}
}

impl fmt::Debug for NodeId {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "NodeId({self})")
	}
}

impl FromStr for NodeId {
	type Err = ParseNodeIdError;

	fn from_str(text: &str) -> Result<Self, Self::Err> {
		Self::parse(text)
	}
}

impl Serialize for NodeId {
	fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
		if serializer.is_human_readable() {
			serializer.collect_str(self)
		} else {
			serializer.serialize_bytes(&self.0)
		}
	}
}

impl<'de> Deserialize<'de> for NodeId {
	fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
		if deserializer.is_human_readable() {
			deserializer.deserialize_str(IdVisitor)
		} else {
			deserializer.deserialize_bytes(IdVisitor)
		}
	}
}

/// Reads a [`NodeId`] from its text or its bytes (a byte string, or a
/// sequence of 32 numbers from formats without byte strings).
struct IdVisitor;

impl<'de> de::Visitor<'de> for IdVisitor {
	type Value = NodeId;

	fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&tr!("node_id.expected"))
	}

	fn visit_str<E: de::Error>(self, text: &str) -> Result<NodeId, E> {
		text.parse().map_err(E::custom)
	}

	fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<NodeId, E> {
		bytes
			.as_array()
			.copied()
			.map(NodeId)
			.ok_or_else(|| E::invalid_length(bytes.len(), &self))
	}

	fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<NodeId, A::Error> {
		let mut out = [0; 32];
		for (at, byte) in out.iter_mut().enumerate() {
			*byte = seq
				.next_element()?
				.ok_or_else(|| de::Error::invalid_length(at, &self))?;
		}
		Ok(NodeId(out))
	}
}

/// Why text is not a [`NodeId`].
#[derive(Debug, thiserror::Error)]
pub enum ParseNodeIdError {
	/// Neither 64 hex digits nor 52 base32 characters.
	#[error("{}", tr!("node_id.invalid_encoding"))]
	Malformed,
	/// 32 bytes that are no Ed25519 public key.
	#[error("{}", tr!("node_id.invalid_key"))]
	NotAKey(#[source] ed25519_dalek::SignatureError),
}

/// The DER of an Ed25519 PKCS#8 key from its algorithm to its seed: the
/// algorithm identifier, then the private key's octet string holding the
/// 32-byte seed's (RFC 8410; v1 and v2 documents alike).
#[cfg(feature = "server")]
const ED25519_PKCS8_SEED: [u8; 11] =
	[0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];

/// The files a [`NodeKey`] lives in, in its directory, and the name its
/// self-signed certificate carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyFiles {
	/// The key: PKCS#8 DER, mode 0600.
	pub key:       &'static str,
	/// The self-signed certificate, DER.
	pub cert:      &'static str,
	/// The certificate's subject alternative name.
	pub cert_name: &'static str,
}

impl KeyFiles {
	/// A mesh node's key: `node_key` and `node_cert.der`, a certificate for
	/// `stencil-node`.
	pub const NODE: Self =
		Self { key: "node_key", cert: "node_cert.der", cert_name: "stencil-node" };
	/// Tern's host key: `host_key` and `host_cert.der`, a certificate for
	/// `tern`. Changing them makes every Tern host a new host to its clients.
	pub const TERN: Self =
		Self { key: "host_key", cert: "host_cert.der", cert_name: "tern" };
}

/// A node's identity: its Ed25519 key and self-signed certificate (the
/// serving side's; feature `server` makes them).
///
/// The key is generated on first run next to its certificate ([`KeyFiles`])
/// in a directory that must survive reboots: a new key is a new node to
/// every peer. Peers pin the SHA-256 of the certificate's
/// `SubjectPublicKeyInfo`, shown as `SHA256:<base64>`, so a regenerated
/// certificate over the same key keeps the pin.
///
/// The same key proves the node's id to its relay ([`NodeKey::id`] is its
/// public key), and a fingerprint follows from an id
/// ([`NodeId::fingerprint`]), so pinning one pins the other.
pub struct NodeKey {
	/// PKCS#8 DER of the Ed25519 key.
	#[cfg(feature = "server")]
	key:         Vec<u8>,
	/// The self-signed certificate.
	#[cfg(feature = "server")]
	cert:        rustls::pki_types::CertificateDer<'static>,
	/// `SHA256:…` of the public key.
	fingerprint: String,
	/// The Ed25519 seed.
	seed:        [u8; 32],
	/// The node it is (the seed's public key).
	id:          NodeId,
}

#[cfg(feature = "server")]
impl NodeKey {
	/// The key in `dir` (named by `files`), generated (with its directory)
	/// on first run.
	///
	/// # Errors
	/// When the files cannot be read or written, or hold no Ed25519 key.
	pub fn load_or_create(dir: &Path, files: KeyFiles) -> io::Result<Self> {
		Self::load_or_create_with_seed(dir, files, None)
	}

	/// Loads an existing identity, or mixes fresh OS randomness with a boot
	/// seed (a cloud machine's, which runs Unix).
	///
	/// # Errors
	/// As [`NodeKey::load_or_create`], or when the OS has no randomness.
	#[cfg(unix)]
	pub fn load_or_create_seeded(dir: &Path, files: KeyFiles, seed: &[u8; 32]) -> io::Result<Self> {
		match std::fs::metadata(dir.join(files.key)) {
			Ok(_) => return Self::load_or_create(dir, files),
			Err(error) if error.kind() == io::ErrorKind::NotFound => {},
			Err(error) => return Err(error),
		}
		let mut random = [0; 32];
		getrandom::fill(&mut random).map_err(io::Error::other)?;
		Self::load_or_create_seeded_random(dir, files, seed, &random)
	}

	#[cfg(unix)]
	pub(crate) fn load_or_create_seeded_random(
		dir: &Path,
		files: KeyFiles,
		seed: &[u8; 32],
		random: &[u8; 32],
	) -> io::Result<Self> {
		// No workspace HKDF dependency: SHA-256 mixes the independent inputs.
		let mut hash = Sha256::new();
		hash.update(random);
		hash.update(seed);
		Self::load_or_create_with_seed(dir, files, Some(hash.finalize().into()))
	}

	fn load_or_create_with_seed(
		dir: &Path,
		files: KeyFiles,
		new_seed: Option<[u8; 32]>,
	) -> io::Result<Self> {
		let _span = tracing::debug_span!("host_key_load", path = %dir.display()).entered();
		let key_path = dir.join(files.key);
		let cert_path = dir.join(files.cert);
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
				// Private whatever the umask: the directory may be one an
				// application keeps its sockets in.
				stencil_sys::fs::private_dirs()
					.recursive(true)
					.create(dir)?;
				write_private(&key_path, &key.serialize_der())?;
				let _ = std::fs::remove_file(&cert_path);
				key
			},
			Err(error) => return Err(error),
		};
		let cert = if let Ok(der) = std::fs::read(&cert_path) {
			rustls::pki_types::CertificateDer::from(der)
		} else {
			let cert = self_signed(&key, files.cert_name)?;
			std::fs::write(&cert_path, cert.as_ref())?;
			cert
		};
		Self::from_key(&key, cert)
	}

	/// A fresh key and certificate (for `stencil-node`) held in memory only:
	/// for tests and throwaway nodes.
	///
	/// # Errors
	/// When the key or its certificate cannot be made.
	pub fn generate_ephemeral() -> io::Result<Self> {
		let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519).map_err(bad)?;
		let cert = self_signed(&key, KeyFiles::NODE.cert_name)?;
		Self::from_key(&key, cert)
	}

	/// The identity of `key` with its certificate `cert`.
	fn from_key(
		key: &rcgen::KeyPair,
		cert: rustls::pki_types::CertificateDer<'static>,
	) -> io::Result<Self> {
		use rcgen::PublicKeyData as _;
		let spki = key.subject_public_key_info();
		let fingerprint = crate::tls::fingerprint(&spki);
		let der = key.serialize_der();
		let (seed, id) = seed(&der)
			.map(|seed| (seed, NodeId::from_seed(&seed)))
			.filter(|(_, id)| spki.strip_prefix(&ED25519_SPKI[..]) == Some(id.0.as_slice()))
			.ok_or_else(|| {
				io::Error::new(io::ErrorKind::InvalidData, tr!("node_id.not_ed25519").into_owned())
			})?;
		Ok(Self { key: der, cert, fingerprint, seed, id })
	}

	/// PKCS#8 DER of the key, for the TLS server configuration.
	pub(crate) fn key_der(&self) -> &[u8] {
		&self.key
	}

	/// The self-signed certificate.
	pub(crate) const fn cert(&self) -> &rustls::pki_types::CertificateDer<'static> {
		&self.cert
	}
}

impl NodeKey {
	/// The node this key is.
	pub const fn id(&self) -> NodeId {
		self.id
	}

	/// `SHA256:…` of the public key: what peers pin.
	pub fn fingerprint(&self) -> &str {
		&self.fingerprint
	}

	/// The Ed25519 seed, from which the node's relay identity signs
	/// (`relay::RelayIdentity::of`).
	pub(crate) const fn seed(&self) -> &[u8; 32] {
		&self.seed
	}
}

impl NodeId {
	/// Whether `signature` is this node's Ed25519 signature of `message`
	/// (strict: no small-order points, canonical encodings): how the relay
	/// checks a registration.
	#[cfg(any(test, feature = "testing"))]
	pub(crate) fn verifies(&self, message: &[u8], signature: &[u8; 64]) -> bool {
		ed25519_dalek::VerifyingKey::from_bytes(&self.0).is_ok_and(|key| {
			key.verify_strict(message, &ed25519_dalek::Signature::from_bytes(signature))
				.is_ok()
		})
	}
}

impl fmt::Debug for NodeKey {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("NodeKey")
			.field("fingerprint", &self.fingerprint)
			.finish_non_exhaustive()
	}
}

/// An rcgen failure as an I/O error.
#[cfg(feature = "server")]
fn bad(error: rcgen::Error) -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

/// A self-signed certificate for `key` naming `name`.
#[cfg(feature = "server")]
fn self_signed(
	key: &rcgen::KeyPair,
	name: &str,
) -> io::Result<rustls::pki_types::CertificateDer<'static>> {
	let params = rcgen::CertificateParams::new(vec![String::from(name)]).map_err(bad)?;
	Ok(params.self_signed(key).map_err(bad)?.der().clone())
}

/// The 32-byte seed in the DER of an Ed25519 PKCS#8 key.
#[cfg(feature = "server")]
fn seed(der: &[u8]) -> Option<[u8; 32]> {
	let at = der.array_windows().position(|w| w == &ED25519_PKCS8_SEED)? + ED25519_PKCS8_SEED.len();
	der.get(at..)?.first_chunk().copied()
}

/// Writes `bytes` to a new file only its owner can read.
#[cfg(feature = "server")]
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
	use std::io::Write as _;
	let mut file = stencil_sys::fs::private_files()
		.write(true)
		.create_new(true)
		.open(path)?;
	file.write_all(bytes)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// The Ed25519 base point: a valid public key.
	fn base_point() -> NodeId {
		let mut bytes = [0x66; 32];
		bytes[0] = 0x58;
		NodeId(bytes)
	}

	/// 32 bytes that are no point on the curve.
	fn off_curve() -> NodeId {
		let mut bytes = [0; 32];
		bytes[0] = 2;
		NodeId(bytes)
	}

	#[test]
	fn ids_parse_from_hex_in_either_case_and_from_base32_to_one_id() {
		let hex = format!("58{}", "66".repeat(31));
		let base32 = "lbtgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztgmzta";
		for text in [hex.clone(), hex.to_uppercase(), base32.to_owned(), base32.to_uppercase()] {
			assert_eq!(text.parse::<NodeId>().expect(&text), base_point(), "{text}");
		}
		assert_eq!(base_point().to_string(), hex, "displays as lowercase hex");
		assert_eq!(base_point().to_base32(), base32);
		assert_eq!(base_point().short(), "5866666666");
		assert_eq!(format!("{:?}", base_point()), format!("NodeId({hex})"));
	}

	#[test]
	fn text_that_is_no_key_does_not_parse() {
		let text = off_curve().to_string();
		assert!(matches!(text.parse::<NodeId>(), Err(ParseNodeIdError::NotAKey(_))));
		let text = off_curve().to_base32();
		assert!(matches!(text.parse::<NodeId>(), Err(ParseNodeIdError::NotAKey(_))));
		for text in [
			String::new(),
			"58".repeat(31),
			format!("{}0", "58".repeat(32)),
			format!("zz{}", "66".repeat(31)),
			// 52 characters outside the alphabet, and spare bits set.
			"a".repeat(51) + "1",
			"lbtgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztgmztb".to_owned(),
		] {
			assert!(matches!(text.parse::<NodeId>(), Err(ParseNodeIdError::Malformed)), "{text:?}");
		}
	}

	#[test]
	fn the_fingerprint_is_that_of_the_certificate_key() {
		// What Tern pinned for the same key before ids existed: pins taken
		// either way match.
		assert_eq!(base_point().fingerprint(), "SHA256:SuJVzkKh0nUW4/ZG5nXvT/6nOheWfuH1SVwBworu1GA");
	}

	#[test]
	fn ids_are_hex_text_in_json_and_bytes_in_binary_formats() {
		let id = base_point();
		let json = serde_json::to_string(&id).expect("json");
		assert_eq!(json, format!("\"58{}\"", "66".repeat(31)));
		assert_eq!(serde_json::from_str::<NodeId>(&json).expect("back"), id);
		assert!(
			serde_json::from_str::<NodeId>(&format!("\"{}\"", off_curve())).is_err(),
			"text is checked to be a key"
		);
		let binary = postcard::to_allocvec(&id).expect("postcard");
		assert_eq!(binary.len(), 33, "a length byte and the 32 bytes");
		assert_eq!(&binary[1..], &id.0);
		assert_eq!(postcard::from_bytes::<NodeId>(&binary).expect("back"), id);
		let binary = postcard::to_allocvec(&off_curve()).expect("postcard");
		assert_eq!(postcard::from_bytes::<NodeId>(&binary).expect("bytes as they are"), off_curve());
		assert!(postcard::from_bytes::<NodeId>(&[31; 32]).is_err(), "31 bytes are no id");
	}
}
