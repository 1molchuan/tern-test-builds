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

use super::agent::{self, Agent};
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use crate::sshkey::AuthorizedKey;
use crate::sshkey::{self, Key, PrivateKey, PublicKey, Sshsig};

/// The SSHSIG namespace of Tern's proofs (no other use of a key can
/// produce one).
pub(super) const NAMESPACE: &str = "tern-auth@stencil.so";

/// `authorized_keys` options that restrict nothing Tern offers (it forwards
/// no ports, agents or X11 and runs no `~/.ssh/rc`). An entry with any
/// other option (`command=`, `from=`, `restrict`, `no-pty`,
/// `cert-authority`, …) is ignored: Tern cannot honor it. The checks from
/// here on are the server's, which iOS never runs.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
	key.fingerprint()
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
		self.public.to_openssh()
	}

	/// An SSHSIG over `message`, in PEM.
	///
	/// # Errors
	/// When the agent refuses or the key cannot sign.
	pub(super) fn sign(&self, message: &[u8]) -> io::Result<String> {
		let data = sshkey::sshsig_data(NAMESPACE, message);
		let signature = match &self.signer {
			Signer::File(key) => key.sign(&data)?,
			Signer::Agent(socket, blob) => {
				let flags = if matches!(self.public.key(), Key::Rsa { .. }) {
					agent::RSA_SHA2_512
				} else {
					0
				};
				agent_signature(Agent::connect(socket)?.sign(blob, &data, flags)?)?
			},
		};
		Ok(Sshsig::new(&self.public, NAMESPACE, signature).to_pem())
	}
}

/// The signature blob in an agent's answer, as it came (a security key's
/// flags and counter follow the signature proper).
///
/// # Errors
/// When it is not an algorithm name and a signature.
fn agent_signature(reply: Vec<u8>) -> io::Result<Vec<u8>> {
	let mut r = sshkey::Reader::new(&reply);
	let name = r
		.string()
		.map(|name| String::from_utf8_lossy(name).into_owned());
	match (name, r.string()) {
		(Ok(_), Ok(_)) => Ok(reply),
		(name, _) => Err(io::Error::other(format!(
			"ssh-agent answered an unusable {} signature",
			name.unwrap_or_default()
		))),
	}
}

/// Why proofs by `key` cannot be checked (and so it is not offered); `None`
/// for the keys of the module docs.
pub(super) fn unsupported(key: &PublicKey) -> Option<String> {
	match key.key() {
		Key::Ed25519(_) | Key::Ecdsa(..) | Key::SkEd25519(..) | Key::SkEcdsaP256(..) => None,
		Key::Rsa { .. } => {
			let bits = key.key().rsa_bits().unwrap_or(0);
			(bits < sshkey::MIN_RSA_BITS).then(|| {
				format!("{bits}-bit RSA key (Tern needs {} bits or more)", sshkey::MIN_RSA_BITS)
			})
		},
		Key::Other(name) => Some(format!("{name} keys are not supported")),
	}
}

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
			public: key.public().clone(),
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
					let mut public = match PublicKey::from_blob(&blob) {
						Ok(public) => public,
						Err(error) => {
							let name = sshkey::Reader::new(&blob).string().map_or_else(
								|_| String::new(),
								|name| String::from_utf8_lossy(name).into_owned(),
							);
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
/// on first use; elsewhere only one Send to cloud already made (a cloud
/// machine authorizes it).
fn device_key() -> Option<PrivateKey> {
	let secrets = stencil_window::secrets();
	#[cfg(any(target_os = "ios", target_os = "android"))]
	let key = crate::device::key(&secrets).map(Some);
	#[cfg(not(any(target_os = "ios", target_os = "android")))]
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
	let key = PrivateKey::from_openssh(&text).map_err(|e| {
		failed(match e {
			sshkey::Error::Encrypted => String::from("encrypted; add it to ssh-agent"),
			e => e.to_string(),
		})
	})?;
	if let Some(reason) = unsupported(key.public()) {
		return Err(failed(reason));
	}
	if matches!(key.public().key(), Key::SkEd25519(..) | Key::SkEcdsaP256(..)) {
		return Err(failed(String::from("a security key signs through ssh-agent; add it there")));
	}
	Ok(Credential { public: key.public().clone(), signer: Signer::File(Box::new(key)) })
}

/// Why a proof was not accepted (logged; the client only hears "denied").
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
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
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) fn authorized_keys(path: &Path) -> Vec<PublicKey> {
	std::fs::read_to_string(path).map_or_else(|_| Vec::new(), |text| parse_authorized_keys(&text))
}

/// The keys in `authorized_keys` text that may log in (entries with options
/// Tern cannot honor left out).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub(super) fn parse_authorized_keys(text: &str) -> Vec<PublicKey> {
	sshkey::authorized_keys(text)
		.filter(honorable)
		.map(|entry| entry.key)
		.collect()
}

/// Whether every option on `entry` is one Tern honors by construction.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn honorable(entry: &AuthorizedKey) -> bool {
	entry.options.iter().all(|opt| {
		let name = opt.split('=').next().unwrap_or(opt).to_ascii_lowercase();
		HARMLESS_OPTIONS.contains(&name.as_str())
	})
}

/// Checks a proof: `offered` is authorized, `signature` (SSHSIG PEM) is by
/// it, in [`NAMESPACE`], over `message`.
///
/// # Errors
/// The first [`Reject`] that applies.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
#[tracing::instrument(level = "debug", skip_all, name = "remote_proof")]
pub(super) fn verify(
	offered: &PublicKey,
	authorized: &[PublicKey],
	signature: &str,
	message: &[u8],
) -> Result<(), Reject> {
	if !authorized.iter().any(|k| k.blob() == offered.blob()) {
		return Err(Reject::NotAuthorized);
	}
	if unsupported(offered).is_some() {
		return Err(Reject::Unsupported);
	}
	let sig = Sshsig::from_pem(signature).map_err(|_| Reject::Malformed)?;
	if sig.public != offered.blob() {
		return Err(Reject::WrongKey);
	}
	offered
		.verify(&sig, NAMESPACE, message)
		.map_err(|_| Reject::BadSignature)
}

// The service's checks and a Unix `ssh-agent`.
#[cfg(all(test, unix, not(any(target_os = "ios", target_os = "android"))))]
mod tests {
	use super::*;

	/// A fresh Ed25519 key.
	fn key(comment: &str) -> PrivateKey {
		PrivateKey::ed25519(comment).expect("key")
	}

	/// A credential signing with `key` from memory.
	fn credential(key: &PrivateKey) -> Credential {
		Credential { public: key.public().clone(), signer: Signer::File(Box::new(key.clone())) }
	}

	#[test]
	fn a_good_key_passes_and_wrong_keys_replays_and_junk_fail() {
		let me = key("me@laptop");
		let other = key("other");
		let authorized = vec![me.public().clone()];
		let pem = me.public().to_openssh();
		let (a, b, nonce) = ([1; 32], [2; 32], [3; 32]);
		let message = transcript(&a, &nonce, "me", &pem);
		let proof = credential(&me).sign(&message).expect("signs");
		assert_eq!(verify(me.public(), &authorized, &proof, &message), Ok(()));
		// Replayed on another connection (another exporter), for another
		// user, or answering another nonce.
		assert_eq!(
			verify(me.public(), &authorized, &proof, &transcript(&b, &nonce, "me", &pem)),
			Err(Reject::BadSignature)
		);
		assert_eq!(
			verify(me.public(), &authorized, &proof, &transcript(&a, &nonce, "root", &pem)),
			Err(Reject::BadSignature)
		);
		assert_eq!(
			verify(me.public(), &authorized, &proof, &transcript(&a, &[4; 32], "me", &pem)),
			Err(Reject::BadSignature)
		);
		// A key nobody authorized, and a signature by another key than the
		// one offered.
		let theirs = credential(&other).sign(&message).expect("signs");
		assert_eq!(
			verify(other.public(), &authorized, &theirs, &message),
			Err(Reject::NotAuthorized)
		);
		assert_eq!(verify(me.public(), &authorized, &theirs, &message), Err(Reject::WrongKey));
		// A signature from another namespace (an ordinary `ssh-keygen -Y
		// sign`, say) proves nothing here.
		let signature = me
			.sign(&sshkey::sshsig_data("git", &message))
			.expect("signs");
		let git = Sshsig::new(me.public(), "git", signature).to_pem();
		assert_eq!(verify(me.public(), &authorized, &git, &message), Err(Reject::BadSignature));
		assert_eq!(verify(me.public(), &authorized, "junk", &message), Err(Reject::Malformed));
	}

	#[test]
	fn a_security_key_ecdsa_proof_from_the_agent_verifies_with_its_flags_and_counter() {
		use p256::ecdsa::signature::Signer as _;
		use sha2::{Digest as _, Sha256};
		const APPLICATION: &str = "ssh:";
		// A P-256 key stands in for the security key's.
		let ec = p256::ecdsa::SigningKey::from_slice(&[7; 32]).expect("key");
		let mut blob = Vec::new();
		for field in [
			&b"sk-ecdsa-sha2-nistp256@openssh.com"[..],
			b"nistp256",
			ec.verifying_key().to_sec1_point(false).as_bytes(),
			APPLICATION.as_bytes(),
		] {
			sshkey::put_string(&mut blob, field);
		}
		let sk = PublicKey::from_blob(&blob).expect("a security key");
		assert_eq!(unsupported(&sk), None, "offered");
		let message = transcript(&[1; 32], &[2; 32], "me", &sk.to_openssh());
		let data = sshkey::sshsig_data(NAMESPACE, &message);
		// What the agent answers: the key's signature over the application's
		// and the data's hashes around its flags (user present) and counter,
		// both also after the signature string.
		let reply = |flags: u8, counter: u32| {
			let mut signed = Sha256::digest(APPLICATION).to_vec();
			signed.push(flags);
			signed.extend_from_slice(&counter.to_be_bytes());
			signed.extend_from_slice(Sha256::digest(&data).as_slice());
			let ecdsa: p256::ecdsa::Signature = ec.sign(&signed);
			let (r, s) = ecdsa.split_bytes();
			let mut body = Vec::new();
			sshkey::put_mpint(&mut body, &r);
			sshkey::put_mpint(&mut body, &s);
			let mut out = Vec::new();
			sshkey::put_string(&mut out, b"sk-ecdsa-sha2-nistp256@openssh.com");
			sshkey::put_string(&mut out, &body);
			out.push(flags);
			out.extend_from_slice(&counter.to_be_bytes());
			out
		};
		let signed = Sshsig::new(&sk, NAMESPACE, agent_signature(reply(0x01, 7)).expect("decodes"));
		assert_eq!(verify(&sk, std::slice::from_ref(&sk), &signed.to_pem(), &message), Ok(()));
		// The counter is signed: a proof claiming another one fails.
		let mut forged = reply(0x01, 7);
		let last = forged.len() - 1;
		forged[last] ^= 1;
		let forged = Sshsig::new(&sk, NAMESPACE, forged).to_pem();
		assert_eq!(
			verify(&sk, std::slice::from_ref(&sk), &forged, &message),
			Err(Reject::BadSignature)
		);
	}

	#[test]
	fn authorized_keys_entries_with_unenforceable_options_are_ignored() {
		let keys: Vec<PrivateKey> = (0..10).map(|i| key(&format!("k{i}"))).collect();
		let line = |opts: &str, k: &PrivateKey| format!("{opts}{}\n", k.public().to_openssh());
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
		let ok = |k: &PrivateKey| allowed.iter().any(|a| a.blob() == k.public().blob());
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
		let field = match credential.public().key() {
			Key::Ecdsa(sshkey::Curve::P256, _) => Some(32),
			Key::Ecdsa(sshkey::Curve::P384, _) => Some(48),
			Key::Ecdsa(sshkey::Curve::P521, _) => Some(66),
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
				let sig = Sshsig::from_pem(&proof).expect("sshsig");
				let mut r = sshkey::Reader::new(sig.body().expect("an ECDSA signature"));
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
