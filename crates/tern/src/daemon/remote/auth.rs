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

use std::{
	io,
	path::{Path, PathBuf},
};

#[cfg(all(unix, not(target_os = "ios")))]
use ssh_key::authorized_keys::Entry;
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey, PublicKey, Signature, SshSig};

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
#[cfg(all(unix, not(target_os = "ios")))]
pub(super) fn fingerprint(key: &PublicKey) -> String {
	key.fingerprint(HashAlg::Sha256).to_string()
}

/// The key as an identity: its fingerprint, then its comment if any.
#[cfg(all(unix, not(target_os = "ios")))]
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
		let sig = match &self.signer {
			Signer::File(key) => key.sign(NAMESPACE, HashAlg::Sha512, message).map_err(bad)?,
			Signer::Agent(socket, blob) => {
				let data = SshSig::signed_data(NAMESPACE, HashAlg::Sha512, message).map_err(bad)?;
				let flags = if matches!(self.public.algorithm(), Algorithm::Rsa { .. }) {
					agent::RSA_SHA2_512
				} else {
					0
				};
				let (algorithm, bytes) =
					agent::split_signature(&Agent::connect(socket)?.sign(blob, &data, flags)?)?;
				let signature =
					Signature::new(Algorithm::new(&algorithm).map_err(bad)?, bytes).map_err(bad)?;
				SshSig::new(self.public.key_data().clone(), NAMESPACE, HashAlg::Sha512, signature)
					.map_err(bad)?
			},
		};
		sig.to_pem(LineEnding::LF).map_err(bad)
	}
}

/// The keys `source` offers: for `Auto` this device's key
/// ([`crate::device`]) first, so that it is within the keys a hello may
/// offer however many the agent holds; then agent keys (from the agent on
/// `agent`: [`agent::socket`]); `Auto` then tries `identity_files` (the
/// host's `IdentityFile`s) before the default key files, skipping any it
/// cannot use (a public key whose private half is in the agent, an
/// encrypted key).
///
/// # Errors
/// When a named key file cannot be read or is encrypted, or `Agent` finds
/// no agent.
#[tracing::instrument(level = "debug", skip_all, name = "remote_credentials")]
pub(super) fn credentials(
	source: &KeySource,
	agent: Option<&Path>,
	identity_files: &[PathBuf],
) -> io::Result<Vec<Credential>> {
	let mut out = Vec::new();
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
			Ok((socket, keys)) => out.extend(keys.into_iter().filter_map(|(blob, comment)| {
				let mut public = PublicKey::from_bytes(&blob).ok()?;
				public.set_comment(comment);
				Some(Credential { public, signer: Signer::Agent(socket.to_path_buf(), blob) })
			})),
			Err(error) if *source == KeySource::Agent => return Err(error),
			Err(_) => {},
		}
	}
	match source {
		KeySource::File(path) => out.push(key_file(path)?),
		KeySource::Auto => {
			let ssh = crate::session::home_dir().join(".ssh");
			let defaults = ["id_ed25519", "id_ecdsa", "id_rsa"].map(|name| ssh.join(name));
			let mut tried = Vec::new();
			for path in identity_files.iter().chain(&defaults) {
				if !tried.contains(&path) {
					tried.push(path);
					out.extend(key_file(path).ok());
				}
			}
		},
		KeySource::Agent => {},
	}
	Ok(out)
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
/// agent: nothing here can ask for a passphrase).
fn key_file(path: &Path) -> io::Result<Credential> {
	let key = PrivateKey::read_openssh_file(path)
		.map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
	if key.is_encrypted() {
		return Err(io::Error::other(format!(
			"{} is encrypted; add it to ssh-agent",
			path.display()
		)));
	}
	Ok(Credential { public: key.public_key().clone(), signer: Signer::File(Box::new(key)) })
}

/// Why a proof was not accepted (logged; the client only hears "denied").
#[cfg(all(unix, not(target_os = "ios")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reject {
	/// The key is not in the user's `authorized_keys` (or only with options
	/// Tern cannot honor).
	NotAuthorized,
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

	#[test]
	fn agent_keys_sign_proofs_that_verify() {
		let dir = tempfile::tempdir().expect("tmp");
		let socket = dir.path().join("agent.sock");
		let Ok(mut agent) = std::process::Command::new("ssh-agent")
			.arg("-D")
			.arg("-a")
			.arg(&socket)
			.stdout(std::process::Stdio::null())
			.spawn()
		else {
			eprintln!("no ssh-agent here; skipping");
			return;
		};
		let me = key("agent-key");
		let file = dir.path().join("id_ed25519");
		me.write_openssh_file(&file, LineEnding::LF)
			.expect("key file");
		std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600))
			.expect("chmod");
		let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
		while !socket.exists() && std::time::Instant::now() < deadline {
			std::thread::sleep(std::time::Duration::from_millis(20));
		}
		let added = std::process::Command::new("ssh-add")
			.arg(&file)
			.env("SSH_AUTH_SOCK", &socket)
			.output()
			.expect("ssh-add runs");
		assert!(added.status.success(), "ssh-add: {}", String::from_utf8_lossy(&added.stderr));
		let creds = credentials(&KeySource::Agent, Some(&socket), &[]);
		let message = transcript(&[1; 32], &[2; 32], "me", "k");
		let proof = creds
			.as_ref()
			.ok()
			.and_then(|c| c.first())
			.map(|c| (c.public.clone(), c.sign(&message)));
		let _ = agent.kill();
		let _ = agent.wait();
		let (public, proof) = proof.expect("the agent lists the key");
		assert_eq!(public.key_data(), me.public_key().key_data());
		assert_eq!(public.comment(), "agent-key", "the agent's comment names the key");
		let proof = proof.expect("the agent signs");
		assert_eq!(verify(me.public_key(), &[me.public_key().clone()], &proof, &message), Ok(()));
	}
}
