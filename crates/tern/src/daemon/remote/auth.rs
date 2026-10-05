//! SSH-key authentication: the client signs a challenge bound to the TLS
//! connection with a key from `ssh-agent` or a key file; the server checks
//! the key against the target user's `authorized_keys` and the signature
//! against the transcript.
//!
//! The signature is an SSHSIG (namespace [`NAMESPACE`], SHA-512) over
//! [`transcript`]: the connection's TLS exporter, the server's nonce, the
//! user and the key. The exporter differs on every connection and only its
//! two ends know it, so a captured proof cannot be replayed elsewhere or
//! relayed by a man in the middle.
//!
//! Keys are Ed25519, ECDSA (NIST P-256, P-384, P-521), RSA of 2048 bits or
//! more, and, through the agent, security keys (`sk-ssh-ed25519`,
//! `sk-ecdsa-sha2-nistp256`); [`unsupported`] says why any other is not
//! offered.

use std::{
	io,
	path::{Path, PathBuf},
};

use base64::Engine as _;
#[cfg(all(unix, not(target_os = "ios")))]
use ssh_key::authorized_keys::Entry;
use ssh_key::{
	Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey, Signature, SshSig,
	private::{KeypairData, RsaKeypair},
	public::KeyData,
};

use super::agent::{self, Agent};

/// The SSHSIG namespace of Tern's proofs (no other use of a key can
/// produce one).
pub(super) const NAMESPACE: &str = "tern-auth@stencil.so";

/// `authorized_keys` options that restrict nothing Tern offers (it forwards
/// no ports, agents or X11 and runs no `~/.ssh/rc`). An entry with any
/// other option (`command=`, `from=`, `restrict`, `no-pty`,
/// `cert-authority`, …) is ignored: Tern cannot honor it. The checks from
/// here on are the server's, which iOS never runs.
#[cfg(all(unix, not(target_os = "ios")))]
const HARMLESS_OPTIONS: [&str; 10] = [
	"no-port-forwarding",
	"no-agent-forwarding",
	"no-x11-forwarding",
	"no-user-rc",
	"port-forwarding",
	"agent-forwarding",
	"x11-forwarding",
	"user-rc",
	"pty",
	"environment",
];

/// What the proof signs.
pub(super) fn transcript(exporter: &[u8; 32], nonce: &[u8; 32], user: &str, key: &str) -> Vec<u8> {
	let mut out = b"tern-auth-v1\0".to_vec();
	out.extend_from_slice(exporter);
	out.extend_from_slice(nonce);
	out.extend_from_slice(user.as_bytes());
	out.push(0);
	out.extend_from_slice(key.as_bytes());
	out
}

/// `SHA256:…` of an SSH key, as `ssh-keygen -l` shows it.
pub(super) fn fingerprint(key: &PublicKey) -> String {
	key.fingerprint(HashAlg::Sha256).to_string()
}

/// The key as an identity: its fingerprint, then its comment if any.
pub(super) fn principal(key: &PublicKey) -> String {
	match key.comment() {
		"" => fingerprint(key),
		comment => format!("{} {comment}", fingerprint(key)),
	}
}

/// Where a client's keys come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum KeySource {
	/// Every key `ssh-agent` holds, then `ssh_config`'s `IdentityFile`s, then
	/// the default key files.
	Auto,
	/// Only `ssh-agent`.
	Agent,
	/// Only this unencrypted key file.
	File(std::path::PathBuf),
}

/// A key the client can prove it holds.
#[derive(Clone)]
pub(super) struct Credential {
	/// The public half.
	public: PublicKey,
	/// Who signs.
	signer: Signer,
}

/// Who signs for a [`Credential`].
#[derive(Clone)]
enum Signer {
	/// The `ssh-agent` on this socket, with the key's blob.
	Agent(std::path::PathBuf, Vec<u8>),
	/// A private key read from a file.
	File(Box<PrivateKey>),
}

impl Credential {
	/// The public key (with the agent's or the file's comment).
	pub(super) const fn public(&self) -> &PublicKey {
		&self.public
	}

	/// The public key in OpenSSH format (what the hello offers).
	pub(super) fn openssh(&self) -> String {
		self.public.to_openssh().unwrap_or_default()
	}

	/// An SSHSIG over `message`, in PEM.
	///
	/// # Errors
	/// When the agent refuses or the key cannot sign.
	pub(super) fn sign(&self, message: &[u8]) -> io::Result<String> {
		let bad = |e: ssh_key::Error| io::Error::other(e.to_string());
		let data = SshSig::signed_data(NAMESPACE, HashAlg::Sha512, message).map_err(bad)?;
		let signature = match &self.signer {
			Signer::File(key) => {
				let KeypairData::Rsa(rsa) = key.key_data() else {
					let sig = key.sign(NAMESPACE, HashAlg::Sha512, message).map_err(bad)?;
					return sshsig_pem(&sig).map_err(bad);
				};
				rsa_signature(rsa, &data)?
			},
			Signer::Agent(socket, blob) => {
				let flags = if matches!(self.public.algorithm(), Algorithm::Rsa { .. }) {
					agent::RSA_SHA2_512
				} else {
					0
				};
				agent_signature(&Agent::connect(socket)?.sign(blob, &data, flags)?)?
			},
		};
		proof(&self.public, signature)
	}
}

/// The signature in an agent's answer (`reply`, OpenSSH's encoding).
///
/// # Errors
/// When it is not one ssh-key reads.
fn agent_signature(reply: &[u8]) -> io::Result<Signature> {
	// The whole blob: a security key's signature carries its flags and
	// counter after the signature proper.
	Signature::try_from(reply).map_err(|e| {
		let name = agent::Cursor::new(reply)
			.string()
			.map(|name| String::from_utf8_lossy(name).into_owned())
			.unwrap_or_default();
		io::Error::other(format!("ssh-agent answered an unusable {name} signature: {e}"))
	})
}

/// The SSHSIG proof (PEM) carrying `signature` (over the SSHSIG data in
/// [`NAMESPACE`], SHA-512) by `public`.
///
/// # Errors
/// When it cannot be encoded.
fn proof(public: &PublicKey, signature: Signature) -> io::Result<String> {
	SshSig::new(public.key_data().clone(), NAMESPACE, HashAlg::Sha512, signature)
		.and_then(|sig| sshsig_pem(&sig))
		.map_err(|e| io::Error::other(e.to_string()))
}

/// The flags byte and counter a security key's signature ends with.
const SK_TRAILER: usize = 5;

/// `sig` in PEM, as `ssh-keygen -Y sign` writes it. ssh-key 0.6.7 writes a
/// security key's flags and counter after the signature string (where
/// OpenSSH, and its own reader on the host, look for them) only for
/// `sk-ssh-ed25519`; an `sk-ecdsa-sha2-nistp256` signature it writes with
/// them inside that string, which no reader takes. That one is written
/// here.
fn sshsig_pem(sig: &SshSig) -> ssh_key::Result<String> {
	/// Appends `bytes` as an SSH `string`.
	fn put(out: &mut Vec<u8>, bytes: &[u8]) -> ssh_key::Result<()> {
		let len = u32::try_from(bytes.len()).map_err(|_| ssh_key::Error::FormatEncoding)?;
		out.extend_from_slice(&len.to_be_bytes());
		out.extend_from_slice(bytes);
		Ok(())
	}
	let signature = sig.signature();
	if signature.algorithm() != Algorithm::SkEcdsaSha2NistP256 {
		return sig.to_pem(LineEnding::LF);
	}
	let raw = signature.as_bytes();
	let split = raw
		.len()
		.checked_sub(SK_TRAILER)
		.ok_or(ssh_key::Error::FormatEncoding)?;
	let (ecdsa, trailer) = raw.split_at(split);
	let mut wire = Vec::new();
	put(&mut wire, signature.algorithm().as_str().as_bytes())?;
	put(&mut wire, ecdsa)?;
	wire.extend_from_slice(trailer);
	let mut blob = b"SSHSIG".to_vec();
	blob.extend_from_slice(&sig.version().to_be_bytes());
	put(&mut blob, &PublicKey::from(sig.public_key().clone()).to_bytes()?)?;
	put(&mut blob, sig.namespace().as_bytes())?;
	put(&mut blob, sig.reserved())?;
	put(&mut blob, sig.hash_alg().as_str().as_bytes())?;
	put(&mut blob, &wire)?;
	// Wrapped at 70 columns, as ssh-key (and OpenSSH) wrap it.
	let body = base64::engine::general_purpose::STANDARD.encode(&blob);
	let mut pem = String::from("-----BEGIN SSH SIGNATURE-----\n");
	for (i, c) in body.chars().enumerate() {
		if i > 0 && i.is_multiple_of(70) {
			pem.push('\n');
		}
		pem.push(c);
	}
	pem.push_str("\n-----END SSH SIGNATURE-----\n");
	Ok(pem)
}

/// An `rsa-sha2-512` signature over `data` by `key`. ssh-key 0.6.7 cannot
/// make one: it hands the `rsa` crate the first prime twice for `p` and
/// `q`, which the crate refuses.
fn rsa_signature(key: &RsaKeypair, data: &[u8]) -> io::Result<Signature> {
	use rsa::signature::{RandomizedSigner as _, SignatureEncoding as _};
	let bad = |e: &dyn std::fmt::Display| io::Error::other(format!("RSA key: {e}"));
	let int = |m: &ssh_key::Mpint| {
		m.as_positive_bytes()
			.map(rsa::BigUint::from_bytes_be)
			.ok_or_else(|| bad(&"negative component"))
	};
	let private = rsa::RsaPrivateKey::from_components(
		int(&key.public.n)?,
		int(&key.public.e)?,
		int(&key.private.d)?,
		vec![int(&key.private.p)?, int(&key.private.q)?],
	)
	.map_err(|e| bad(&e))?;
	// Randomized: the private-key operation is blinded.
	let bytes = rsa::pkcs1v15::SigningKey::<rsa::sha2::Sha512>::new(private)
		.try_sign_with_rng(&mut ssh_key::rand_core::OsRng, data)
		.map_err(|e| bad(&e))?
		.to_vec();
	Signature::new(Algorithm::Rsa { hash: Some(HashAlg::Sha512) }, bytes).map_err(|e| bad(&e))
}

/// Why proofs by `key` cannot be checked (and so it is not offered); `None`
/// for the keys of the module docs.
pub(super) fn unsupported(key: &PublicKey) -> Option<String> {
	match key.key_data() {
		KeyData::Ed25519(_)
		| KeyData::Ecdsa(_)
		| KeyData::SkEd25519(_)
		| KeyData::SkEcdsaSha2NistP256(_) => None,
		KeyData::Rsa(rsa) => {
			let n = rsa.n.as_positive_bytes().unwrap_or_default();
			let bits = n
				.first()
				.map_or(0, |top| n.len() * 8 - top.leading_zeros() as usize);
			(bits < MIN_RSA_BITS)
				.then(|| format!("{bits}-bit RSA key (Tern needs {MIN_RSA_BITS} bits or more)"))
		},
		_ => Some(format!("{} keys are not supported", key.algorithm())),
	}
}

/// The smallest RSA key that verifies (ssh-key refuses smaller moduli).
const MIN_RSA_BITS: usize = 2048;

/// A key [`inventory`] found but does not offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Skipped {
	/// The key: its file, or the agent key's [`fingerprint`] and comment
	/// (`ssh-agent` when the agent itself could not be reached).
	pub(super) key:    String,
	/// Why.
	pub(super) reason: String,
}

/// The keys `source` offers ([`inventory`]), the skipped ones logged.
///
/// # Errors
/// As [`inventory`].
pub(super) fn credentials(
	source: &KeySource,
	agent: Option<&Path>,
	identity_files: &[PathBuf],
) -> io::Result<Vec<Credential>> {
	let (keys, skipped) = inventory(source, agent, identity_files)?;
	for Skipped { key, reason } in &skipped {
		tracing::debug!(key = %key, reason = %reason, "key not offered");
	}
	Ok(keys)
}

/// The keys `source` offers, in order, and those it skips: for `Auto` this
/// device's key ([`crate::device`]) first, so that it is within the keys a
/// hello may offer however many the agent holds; then agent keys in the
/// agent's order (from the agent on `agent`: [`agent::socket`]); `Auto`
/// then tries `identity_files` (the host's `IdentityFile`s, in order)
/// before the default `~/.ssh/id_ed25519`, `id_ecdsa` and `id_rsa`. Skipped
/// are keys of an [`unsupported`] kind (certificates, DSA, short RSA), key
/// files that are encrypted, unreadable or a security key's (those sign
/// through the agent), and an unreachable agent; missing key files are not
/// worth a mention.
///
/// # Errors
/// When a named key file cannot be used, or `Agent` finds no agent.
#[tracing::instrument(level = "debug", skip_all, name = "remote_credentials")]
pub(super) fn inventory(
	source: &KeySource,
	agent: Option<&Path>,
	identity_files: &[PathBuf],
) -> io::Result<(Vec<Credential>, Vec<Skipped>)> {
	let mut out = Vec::new();
	let mut skipped = Vec::new();
	if *source == KeySource::Auto {
		out.extend(device_key().map(|key| Credential {
			public: key.public_key().clone(),
			signer: Signer::File(Box::new(key)),
		}));
	}
	if matches!(source, KeySource::Auto | KeySource::Agent) {
		let socket = agent.ok_or_else(|| {
			io::Error::new(
				io::ErrorKind::NotFound,
				"no ssh-agent (SSH_AUTH_SOCK unset or IdentityAgent none)",
			)
		});
		match socket.and_then(|s| Agent::connect(s)?.identities().map(|keys| (s, keys))) {
			Ok((socket, keys)) => {
				for (blob, comment) in keys {
					let mut public = match PublicKey::from_bytes(&blob) {
						Ok(public) => public,
						Err(error) => {
							let name = agent::Cursor::new(&blob)
								.string()
								.map(|name| String::from_utf8_lossy(name).into_owned())
								.unwrap_or_default();
							skipped.push(Skipped {
								key:    format!("{name} {comment}"),
								reason: format!("unreadable public key: {error}"),
							});
							continue;
						},
					};
					public.set_comment(comment);
					match unsupported(&public) {
						Some(reason) => skipped.push(Skipped { key: principal(&public), reason }),
						None => out.push(Credential {
							public,
							signer: Signer::Agent(socket.to_path_buf(), blob),
						}),
					}
				}
			},
			Err(error) if *source == KeySource::Agent => return Err(error),
			Err(error) => {
				skipped.push(Skipped { key: String::from("ssh-agent"), reason: error.to_string() });
			},
		}
	}
	match source {
		KeySource::File(path) => out.push(key_file(path)?),
		KeySource::Auto => {
			let ssh = crate::session::home_dir().join(".ssh");
			let defaults = ["id_ed25519", "id_ecdsa", "id_rsa"].map(|name| ssh.join(name));
			let mut tried = Vec::new();
			for path in identity_files.iter().chain(&defaults) {
				if tried.contains(&path) || !path.exists() {
					continue;
				}
				tried.push(path);
				match key_file(path) {
					Ok(key) => out.push(key),
					Err(error) => skipped
						.push(Skipped { key: path.display().to_string(), reason: error.to_string() }),
				}
			}
		},
		KeySource::Agent => {},
	}
	Ok((out, skipped))
}

/// This device's key: on iOS, which has neither agent nor `~/.ssh`, made
/// on first use; elsewhere only one Kick off already made (a cloud
/// machine authorizes it).
fn device_key() -> Option<PrivateKey> {
	let secrets = stencil_window::secrets();
	#[cfg(target_os = "ios")]
	let key = crate::device::key(&secrets).map(Some);
	#[cfg(not(target_os = "ios"))]
	let key = crate::device::stored(&secrets);
	key.inspect_err(|error| tracing::debug!(error = %error, "device key unavailable"))
		.ok()
		.flatten()
}

/// The unencrypted private key at `path` (encrypted keys belong in the
/// agent: nothing here can ask for a passphrase), if Tern can sign with it.
fn key_file(path: &Path) -> io::Result<Credential> {
	let failed = |what: String| io::Error::other(format!("{}: {what}", path.display()));
	let text = std::fs::read_to_string(path).map_err(|e| failed(e.to_string()))?;
	let key = private_key(&text).map_err(|e| failed(e.to_string()))?;
	if key.is_encrypted() {
		return Err(failed(String::from("encrypted; add it to ssh-agent")));
	}
	if let Some(reason) = unsupported(key.public_key()) {
		return Err(failed(reason));
	}
	if matches!(key.algorithm(), Algorithm::SkEd25519 | Algorithm::SkEcdsaSha2NistP256) {
		return Err(failed(String::from("a security key signs through ssh-agent; add it there")));
	}
	Ok(Credential { public: key.public_key().clone(), signer: Signer::File(Box::new(key)) })
}

/// The OpenSSH private key `text` holds. OpenSSH writes an ECDSA key's
/// private scalar as an `mpint`, so without leading zero bytes, and
/// ssh-key 0.6 refuses one shorter than the curve's field (one key in 128
/// on P-256 and P-384, one in four on P-521); such a key, unencrypted, is
/// read with the scalar zero-padded.
///
/// # Errors
/// When `text` is not a key ssh-key can read.
fn private_key(text: &str) -> ssh_key::Result<PrivateKey> {
	PrivateKey::from_openssh(text).or_else(|error| {
		padded_ecdsa(text)
			.and_then(|bytes| PrivateKey::from_bytes(&bytes).ok())
			.ok_or(error)
	})
}

/// The binary `openssh-key-v1` key in `text` with its ECDSA private scalar
/// padded to the curve's field size; `None` unless `text` is one
/// unencrypted ECDSA key.
fn padded_ecdsa(text: &str) -> Option<Vec<u8>> {
	const MAGIC: &[u8] = b"openssh-key-v1\0";
	/// Private sections pad to this (the block size of cipher `none`).
	const BLOCK: u8 = 8;
	let body: String = text
		.lines()
		.map(str::trim)
		.filter(|line| !line.starts_with("-----"))
		.collect();
	let raw = base64::engine::general_purpose::STANDARD
		.decode(body)
		.ok()?;
	let mut r = agent::Cursor::new(&raw);
	(r.take(MAGIC.len()).ok()? == MAGIC).then_some(())?;
	let (cipher, kdf, kdf_options) = (r.string().ok()?, r.string().ok()?, r.string().ok()?);
	if cipher != b"none" || r.u32().ok()? != 1 {
		return None;
	}
	let public = r.string().ok()?;
	let mut p = agent::Cursor::new(r.string().ok()?);
	let checks = p.take(8).ok()?;
	let kind = p.string().ok()?;
	let size: usize = match kind {
		b"ecdsa-sha2-nistp256" => 32,
		b"ecdsa-sha2-nistp384" => 48,
		b"ecdsa-sha2-nistp521" => 66,
		_ => return None,
	};
	let (curve, point, scalar, comment) =
		(p.string().ok()?, p.string().ok()?, p.string().ok()?, p.string().ok()?);
	let digits = &scalar[scalar.iter().take_while(|&&b| b == 0).count()..];
	let mut padded = vec![0; size.checked_sub(digits.len())?];
	padded.extend_from_slice(digits);
	if padded[0] & 0x80 != 0 {
		padded.insert(0, 0);
	}
	let mut section = checks.to_vec();
	for field in [kind, curve, point, &padded[..], comment] {
		agent::put_string(&mut section, field);
	}
	let block = usize::from(BLOCK);
	section.extend((1..=BLOCK).take((block - section.len() % block) % block));
	let mut out = MAGIC.to_vec();
	for field in [cipher, kdf, kdf_options] {
		agent::put_string(&mut out, field);
	}
	out.extend_from_slice(&1_u32.to_be_bytes());
	agent::put_string(&mut out, public);
	agent::put_string(&mut out, &section);
	Some(out)
}

/// Why a proof was not accepted (logged; the client only hears "denied").
#[cfg(all(unix, not(target_os = "ios")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reject {
	/// The key is not in the user's `authorized_keys` (or only with options
	/// Tern cannot honor).
	NotAuthorized,
	/// The key is authorized but of a kind Tern cannot check ([`unsupported`]).
	Unsupported,
	/// The signature is by another key than the one offered.
	WrongKey,
	/// The signature does not verify over this connection's transcript.
	BadSignature,
	/// The proof is not an SSHSIG.
	Malformed,
}

#[cfg(all(unix, not(target_os = "ios")))]
impl std::fmt::Display for Reject {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str(match self {
			Self::NotAuthorized => "key not authorized",
			Self::Unsupported => "key type not supported",
			Self::WrongKey => "signature by another key",
			Self::BadSignature => "signature does not verify",
			Self::Malformed => "malformed proof",
		})
	}
}

/// The keys in `authorized_keys` at `path` that may log in (entries with
/// options Tern cannot honor left out); none when it is missing.
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) fn authorized_keys(path: &Path) -> Vec<PublicKey> {
	std::fs::read_to_string(path).map_or_else(|_| Vec::new(), |text| parse_authorized_keys(&text))
}

/// The keys in `authorized_keys` text that may log in (entries with options
/// Tern cannot honor left out).
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) fn parse_authorized_keys(text: &str) -> Vec<PublicKey> {
	ssh_key::AuthorizedKeys::new(text)
		.filter_map(Result::ok)
		.filter(honorable)
		.map(|e| e.public_key().clone())
		.collect()
}

/// Whether every option on `entry` is one Tern honors by construction.
#[cfg(all(unix, not(target_os = "ios")))]
fn honorable(entry: &Entry) -> bool {
	entry.config_opts().iter().all(|opt| {
		let name = opt.split('=').next().unwrap_or(opt).to_ascii_lowercase();
		HARMLESS_OPTIONS.contains(&name.as_str())
	})
}

/// Checks a proof: `offered` is authorized, `signature` (SSHSIG PEM) is by
/// it, in [`NAMESPACE`], over `message`.
///
/// # Errors
/// The first [`Reject`] that applies.
#[cfg(all(unix, not(target_os = "ios")))]
#[tracing::instrument(level = "debug", skip_all, name = "remote_proof")]
pub(super) fn verify(
	offered: &PublicKey,
	authorized: &[PublicKey],
	signature: &str,
	message: &[u8],
) -> Result<(), Reject> {
	if !authorized
		.iter()
		.any(|k| k.key_data() == offered.key_data())
	{
		return Err(Reject::NotAuthorized);
	}
	if unsupported(offered).is_some() {
		return Err(Reject::Unsupported);
	}
	let sig = SshSig::from_pem(signature).map_err(|_| Reject::Malformed)?;
	if sig.public_key() != offered.key_data() {
		return Err(Reject::WrongKey);
	}
	offered
		.verify(NAMESPACE, message, &sig)
		.map_err(|_| Reject::BadSignature)
}

// The service's checks and a Unix `ssh-agent`.
#[cfg(all(test, unix, not(target_os = "ios")))]
mod tests {
	use ssh_key::rand_core::OsRng;

	use super::*;

	/// A fresh Ed25519 key.
	fn key(comment: &str) -> PrivateKey {
		let mut key = PrivateKey::random(&mut OsRng, Algorithm::Ed25519).expect("key");
		key.set_comment(comment);
		key
	}

	/// A credential signing with `key` from memory.
	fn credential(key: &PrivateKey) -> Credential {
		Credential { public: key.public_key().clone(), signer: Signer::File(Box::new(key.clone())) }
	}

	#[test]
	fn a_good_key_passes_and_wrong_keys_replays_and_junk_fail() {
		let me = key("me@laptop");
		let other = key("other");
		let authorized = vec![me.public_key().clone()];
		let pem = me.public_key().to_openssh().expect("openssh");
		let (a, b, nonce) = ([1; 32], [2; 32], [3; 32]);
		let message = transcript(&a, &nonce, "me", &pem);
		let proof = credential(&me).sign(&message).expect("signs");
		assert_eq!(verify(me.public_key(), &authorized, &proof, &message), Ok(()));
		// Replayed on another connection (another exporter), for another
		// user, or answering another nonce.
		assert_eq!(
			verify(me.public_key(), &authorized, &proof, &transcript(&b, &nonce, "me", &pem)),
			Err(Reject::BadSignature)
		);
		assert_eq!(
			verify(me.public_key(), &authorized, &proof, &transcript(&a, &nonce, "root", &pem)),
			Err(Reject::BadSignature)
		);
		assert_eq!(
			verify(me.public_key(), &authorized, &proof, &transcript(&a, &[4; 32], "me", &pem)),
			Err(Reject::BadSignature)
		);
		// A key nobody authorized, and a signature by another key than the
		// one offered.
		let theirs = credential(&other).sign(&message).expect("signs");
		assert_eq!(
			verify(other.public_key(), &authorized, &theirs, &message),
			Err(Reject::NotAuthorized)
		);
		assert_eq!(verify(me.public_key(), &authorized, &theirs, &message), Err(Reject::WrongKey));
		// A signature from another namespace (an ordinary `ssh-keygen -Y
		// sign`, say) proves nothing here.
		let git = me
			.sign("git", HashAlg::Sha512, &message)
			.expect("signs")
			.to_pem(LineEnding::LF)
			.expect("pem");
		assert_eq!(verify(me.public_key(), &authorized, &git, &message), Err(Reject::BadSignature));
		assert_eq!(verify(me.public_key(), &authorized, "junk", &message), Err(Reject::Malformed));
	}

	#[test]
	fn a_security_key_ecdsa_proof_from_the_agent_verifies_with_its_flags_and_counter() {
		use rsa::signature::Signer as _;
		use ssh_key::{
			EcdsaCurve,
			public::{EcdsaPublicKey, SkEcdsaSha2NistP256},
			sha2::{Digest as _, Sha256},
		};
		const APPLICATION: &str = "ssh:";
		// A P-256 key stands in for the security key's.
		let ec = PrivateKey::random(&mut OsRng, Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 })
			.expect("key");
		let KeyData::Ecdsa(EcdsaPublicKey::NistP256(point)) = ec.public_key().key_data() else {
			panic!("a P-256 key");
		};
		let sk = PublicKey::from(KeyData::SkEcdsaSha2NistP256(SkEcdsaSha2NistP256::new(
			*point,
			APPLICATION,
		)));
		assert_eq!(unsupported(&sk), None, "offered");
		let message = transcript(&[1; 32], &[2; 32], "me", &sk.to_openssh().expect("openssh"));
		let data = SshSig::signed_data(NAMESPACE, HashAlg::Sha512, &message).expect("data");
		// What the agent answers: the key's signature over the application's
		// and the data's hashes around its flags (user present) and counter,
		// both also after the signature string.
		let reply = |flags: u8, counter: u32| {
			let mut signed = Sha256::digest(APPLICATION).to_vec();
			signed.push(flags);
			signed.extend_from_slice(&counter.to_be_bytes());
			signed.extend_from_slice(&Sha256::digest(&data));
			let ecdsa: Signature = ec.try_sign(&signed).expect("signs");
			let mut out = Vec::new();
			for field in [Algorithm::SkEcdsaSha2NistP256.as_str().as_bytes(), ecdsa.as_bytes()] {
				out.extend_from_slice(&u32::try_from(field.len()).expect("len").to_be_bytes());
				out.extend_from_slice(field);
			}
			out.push(flags);
			out.extend_from_slice(&counter.to_be_bytes());
			out
		};
		let signed = proof(&sk, agent_signature(&reply(0x01, 7)).expect("decodes")).expect("pem");
		assert_eq!(verify(&sk, std::slice::from_ref(&sk), &signed, &message), Ok(()));
		// The counter is signed: a proof claiming another one fails.
		let mut forged = agent_signature(&reply(0x01, 7))
			.expect("decodes")
			.as_bytes()
			.to_vec();
		let last = forged.len() - 1;
		forged[last] ^= 1;
		let forged = Signature::new(Algorithm::SkEcdsaSha2NistP256, forged).expect("signature");
		let forged = proof(&sk, forged).expect("pem");
		assert_eq!(
			verify(&sk, std::slice::from_ref(&sk), &forged, &message),
			Err(Reject::BadSignature)
		);
	}

	#[test]
	fn authorized_keys_entries_with_unenforceable_options_are_ignored() {
		let keys: Vec<PrivateKey> = (0..10).map(|i| key(&format!("k{i}"))).collect();
		let line = |opts: &str, k: &PrivateKey| {
			format!("{opts}{}\n", k.public_key().to_openssh().expect("openssh"))
		};
		let text = [
			line("", &keys[0]),
			line("no-port-forwarding,no-agent-forwarding,environment=\"A=b\" ", &keys[1]),
			line("command=\"/bin/true\" ", &keys[2]),
			line("from=\"10.0.0.0/8\" ", &keys[3]),
			line("restrict ", &keys[4]),
			line("expiry-time=\"20300101\" ", &keys[5]),
			line("no-pty ", &keys[6]),
			// One unenforceable option spoils an otherwise harmless list,
			// wherever it stands and however it is spelled.
			line("no-agent-forwarding,expiry-time=\"20300101\",no-x11-forwarding ", &keys[7]),
			line("pty,NO-PTY ", &keys[8]),
			line("no-user-rc,cert-authority ", &keys[9]),
			String::from("# comment\nnot a key\n"),
		]
		.concat();
		let dir = tempfile::tempdir().expect("tmp");
		let path = dir.path().join("authorized_keys");
		std::fs::write(&path, &text).expect("write");
		let allowed = authorized_keys(&path);
		let ok = |k: &PrivateKey| {
			allowed
				.iter()
				.any(|a| a.key_data() == k.public_key().key_data())
		};
		assert!(ok(&keys[0]) && ok(&keys[1]));
		for (i, k) in keys.iter().enumerate().skip(2) {
			assert!(!ok(k), "entry {i} has an option Tern cannot honor");
		}
		assert_eq!(parse_authorized_keys(&text).len(), 2);
		assert!(authorized_keys(&dir.path().join("missing")).is_empty());
	}

	/// An `ssh-agent` on a socket in a temporary directory, killed when
	/// dropped.
	struct TestAgent {
		/// The agent process.
		child:  std::process::Child,
		/// Its socket.
		socket: PathBuf,
	}

	impl TestAgent {
		/// Starts one in `dir`; `None` when there is no `ssh-agent` here.
		fn start(dir: &Path) -> Option<Self> {
			let socket = dir.join("agent.sock");
			let child = std::process::Command::new("ssh-agent")
				.arg("-D")
				.arg("-a")
				.arg(&socket)
				.stdout(std::process::Stdio::null())
				.spawn()
				.ok()?;
			let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
			while !socket.exists() && std::time::Instant::now() < deadline {
				std::thread::sleep(std::time::Duration::from_millis(20));
			}
			Some(Self { child, socket })
		}

		/// `ssh-add`s the key file at `path` (and its certificate, if any).
		fn add(&self, path: &Path) {
			let added = std::process::Command::new("ssh-add")
				.arg(path)
				.env("SSH_AUTH_SOCK", &self.socket)
				.output()
				.expect("ssh-add runs");
			assert!(added.status.success(), "ssh-add: {}", String::from_utf8_lossy(&added.stderr));
		}
	}

	impl Drop for TestAgent {
		fn drop(&mut self) {
			let _ = self.child.kill();
			let _ = self.child.wait();
		}
	}

	/// An unencrypted key made by `ssh-keygen -t kind -b bits` at
	/// `dir/name`, commented `name`.
	fn keygen(dir: &Path, name: &str, kind: &str, bits: &str) -> PathBuf {
		let path = dir.join(name);
		let made = std::process::Command::new("ssh-keygen")
			.args(["-q", "-t", kind, "-b", bits, "-N", "", "-C", name, "-f"])
			.arg(&path)
			.output()
			.expect("ssh-keygen runs");
		assert!(made.status.success(), "ssh-keygen: {}", String::from_utf8_lossy(&made.stderr));
		path
	}

	/// The keys the `authorized_keys` line in `path.pub` authorizes.
	fn authorized(path: &Path) -> Vec<PublicKey> {
		let mut pub_path = path.as_os_str().to_owned();
		pub_path.push(".pub");
		parse_authorized_keys(&std::fs::read_to_string(pub_path).expect("public key"))
	}

	/// Signs proofs over distinct transcripts with `credential`, each of
	/// which must verify against `authorized` (and not over another
	/// transcript). An ECDSA signature is two `mpint`s, `r` and `s`: signing
	/// goes on until one needed a leading zero byte (its top bit set) and one
	/// was shorter than the curve's field, the encodings a fixed-width
	/// conversion gets wrong.
	fn proofs_verify(credential: &Credential, authorized: &[PublicKey]) {
		let field = match credential.public().algorithm() {
			Algorithm::Ecdsa { curve: ssh_key::EcdsaCurve::NistP256 } => Some(32),
			Algorithm::Ecdsa { curve: ssh_key::EcdsaCurve::NistP384 } => Some(48),
			Algorithm::Ecdsa { curve: ssh_key::EcdsaCurve::NistP521 } => Some(66),
			_ => None,
		};
		let (mut padded, mut short) = (false, false);
		let mut i: u32 = 0;
		while i < 4 || (field.is_some() && !(padded && short)) {
			assert!(i < 10_000, "{}: no short or padded r/s in {i} signatures", credential.openssh());
			let mut nonce = [0; 32];
			nonce[..4].copy_from_slice(&i.to_be_bytes());
			let message = transcript(&[1; 32], &nonce, "me", &credential.openssh());
			let proof = credential
				.sign(&message)
				.unwrap_or_else(|e| panic!("proof {i} by {}: {e}", credential.openssh()));
			assert_eq!(
				verify(credential.public(), authorized, &proof, &message),
				Ok(()),
				"proof {i} by {}",
				credential.openssh()
			);
			if i == 0 {
				let elsewhere = transcript(&[9; 32], &nonce, "me", &credential.openssh());
				assert_eq!(
					verify(credential.public(), authorized, &proof, &elsewhere),
					Err(Reject::BadSignature)
				);
			}
			if let Some(field) = field {
				let sig = SshSig::from_pem(&proof).expect("sshsig");
				let mut r = agent::Cursor::new(sig.signature().as_bytes());
				for _ in 0..2 {
					let int = r.string().expect("mpint");
					padded |= int.first() == Some(&0);
					short |= int.iter().skip_while(|&&b| b == 0).count() < field;
				}
			}
			i += 1;
		}
	}

	/// An OpenSSH P-521 key whose private scalar `ssh-keygen` wrote in 65
	/// bytes (as it does for a quarter of them).
	const SHORT_P521: &str = "-----BEGIN OPENSSH PRIVATE KEY-----
b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAArAAAABNlY2RzYS
1zaGEyLW5pc3RwNTIxAAAACG5pc3RwNTIxAAAAhQQA1nAf/OgmGCAUMfbq3RQQOK4WOCMt
J3VGR09exOiomAibpFC77ZDRS/wQln53/6TSpOhN4wOdZqGN6uxF/PF+G50AXX7xddTN28
HqX5Cl6a0DEj+7emdULCHuYkGGmBn6e6CR2P156VFpxW/k+ZNO4elNbOcF1/d4qjOj04IH
mTjAbWkAAAEItSvbE7Ur2xMAAAATZWNkc2Etc2hhMi1uaXN0cDUyMQAAAAhuaXN0cDUyMQ
AAAIUEANZwH/zoJhggFDH26t0UEDiuFjgjLSd1RkdPXsToqJgIm6RQu+2Q0Uv8EJZ+d/+k
0qToTeMDnWahjersRfzxfhudAF1+8XXUzdvB6l+QpemtAxI/u3pnVCwh7mJBhpgZ+nugkd
j9eelRacVv5PmTTuHpTWznBdf3eKozo9OCB5k4wG1pAAAAQWO8HtrXj+vez5XFNnqKPDSU
7DZJyWB6dZkvLNru98mCrCK+cjEW0VSIifUS1uC8ZZHHF8RvsXwamzKD9KkA1BKrAAAACn
Nob3J0LXA1MjEB
-----END OPENSSH PRIVATE KEY-----
";

	#[test]
	fn every_supported_key_type_proves_from_files_and_the_agent() {
		let dir = tempfile::tempdir().expect("tmp");
		let Some(agent) = TestAgent::start(dir.path()) else {
			eprintln!("no ssh-agent here; skipping");
			return;
		};
		let kinds = [
			("id_ed25519", "ed25519", "256"),
			("id_ecdsa256", "ecdsa", "256"),
			("id_ecdsa384", "ecdsa", "384"),
			("id_ecdsa521", "ecdsa", "521"),
			("id_rsa", "rsa", "2048"),
		];
		let mut files = Vec::new();
		for (name, kind, bits) in kinds {
			let path = keygen(dir.path(), name, kind, bits);
			let (keys, skipped) =
				inventory(&KeySource::File(path.clone()), None, &[]).expect("the key file loads");
			assert!(skipped.is_empty(), "{skipped:?}");
			assert_eq!(keys.len(), 1);
			assert_eq!(keys[0].public().comment(), name);
			proofs_verify(&keys[0], &authorized(&path));
			agent.add(&path);
			files.push(path);
		}
		let (keys, skipped) =
			inventory(&KeySource::Agent, Some(&agent.socket), &[]).expect("the agent answers");
		assert!(skipped.is_empty(), "{skipped:?}");
		assert_eq!(keys.len(), kinds.len(), "the agent offers every key");
		for ((key, path), (name, ..)) in keys.iter().zip(&files).zip(kinds) {
			assert_eq!(key.public().comment(), name, "in the agent's order, by its comment");
			proofs_verify(key, &authorized(path));
		}

		let short = dir.path().join("id_short_p521");
		std::fs::write(&short, SHORT_P521).expect("key file");
		let key = key_file(&short).expect("a P-521 key with a short scalar loads");
		assert_eq!(key.public().comment(), "short-p521");
		proofs_verify(&key, &[key.public().clone()]);
	}

	#[test]
	fn keys_that_cannot_prove_are_skipped_with_a_reason() {
		let dir = tempfile::tempdir().expect("tmp");
		let Some(agent) = TestAgent::start(dir.path()) else {
			eprintln!("no ssh-agent here; skipping");
			return;
		};
		let plain = keygen(dir.path(), "id_ed25519", "ed25519", "256");
		let ca = keygen(dir.path(), "ca", "ed25519", "256");
		let signed = std::process::Command::new("ssh-keygen")
			.args(["-q", "-I", "tern", "-n", "me", "-s"])
			.arg(&ca)
			.arg(plain.with_extension("pub"))
			.output()
			.expect("ssh-keygen runs");
		assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));
		let weak = keygen(dir.path(), "id_rsa1024", "rsa", "1024");
		// The key and, beside it, its certificate.
		agent.add(&plain);
		agent.add(&weak);

		let (keys, skipped) =
			inventory(&KeySource::Agent, Some(&agent.socket), &[]).expect("the agent answers");
		let offered: Vec<_> = keys.iter().map(|k| k.public().comment()).collect();
		assert_eq!(offered, ["id_ed25519"], "only the plain Ed25519 key is offered");
		assert_eq!(skipped.len(), 2, "{skipped:?}");
		assert!(
			skipped
				.iter()
				.any(|s| format!("{} {}", s.key, s.reason).contains("cert-v01@openssh.com")),
			"{skipped:?}"
		);
		assert!(
			skipped
				.iter()
				.any(|s| s.key.contains("id_rsa1024") && s.reason.contains("1024-bit RSA")),
			"{skipped:?}"
		);

		let named = inventory(&KeySource::File(weak.clone()), None, &[]).map(|_| ());
		let error = named.expect_err("a named weak key is an error").to_string();
		assert!(error.contains("1024-bit RSA"), "{error}");
		let authorized = authorized(&weak);
		assert_eq!(verify(&authorized[0], &authorized, "junk", b"message"), Err(Reject::Unsupported));
	}
}
