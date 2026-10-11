//! Secure storage in the Secret Service (GNOME Keyring, `KWallet`) through
//! libsecret's `secret-tool`: items with the attributes `service` and
//! `account`, labeled with the service.
//!
//! Secrets are stored hex-encoded behind [`MARKER`] (the tool reads and
//! writes text); an item without the marker, stored by something else, is
//! returned as its raw bytes.
//!
//! `secret-tool lookup` exits 1 without a word both when nothing matches and
//! when the matching item's keyring stayed locked (its unlock prompt
//! dismissed or never shown), so [`get`] asks `secret-tool search`, which
//! lists locked items without prompting, which of the two it was: a locked
//! item is [`HostError::Locked`], not missing.
//!
//! A run of the tool that takes longer than [`TIMEOUT`] is killed and fails,
//! and so does every later call in the process without running it: an
//! activatable Secret Service that never claims its bus name (`KWallet` with
//! its Secret Service API off, a crashing keyring daemon) otherwise holds
//! every call for D-Bus's 25-second timeout, once per round trip. Once the
//! service answered in the process, a `lookup` or `store` (either can wait
//! on an unlock prompt) gets [`PROMPT_TIMEOUT`] instead, and outliving it is
//! [`HostError::Locked`] alone: nobody unlocked the keyring in time. Until
//! then [`get`] asks with `search` first, so a prompt never runs against
//! the short limit.
//!
//! [`encrypt`] seals with AES-256-GCM under a random 32-byte key kept as the
//! secret of account [`KEY_ACCOUNT`] under the service (created by the
//! first [`encrypt`], cached for the process), in the macOS host's envelope:
//! [`VERSION`], a random 12-byte nonce, then the ciphertext and its 16-byte
//! tag; the version byte is authenticated as associated data.

use std::{
	collections::HashMap,
	io::{Read, Write},
	process::{Command, Stdio},
	sync::{
		LazyLock,
		atomic::{AtomicBool, Ordering},
	},
	time::Duration,
};

use aes_gcm::{
	Aes256Gcm, KeyInit,
	aead::{AeadInOut, inout::InOutBuf},
};
use parking_lot::Mutex;
use stencil_encoding::hex;

use crate::HostError;

/// The account under each service holding its [`encrypt`] key.
const KEY_ACCOUNT: &str = "safe-storage";
/// Prefix of the hex text this host stores.
const MARKER: &str = "stencil-hex:";
/// The first byte of every envelope [`encrypt`] produces.
const VERSION: u8 = 1;
/// AES-GCM nonce length.
const NONCE_LEN: usize = 12;
/// AES-GCM tag length.
const TAG_LEN: usize = 16;
/// Envelope bytes around the ciphertext: version, nonce and tag.
const OVERHEAD: usize = 1 + NONCE_LEN + TAG_LEN;
/// What [`decrypt`] reports for input [`encrypt`] did not produce.
const FOREIGN: &str = "not encrypted by this app";
/// How long one `secret-tool` run may take before the Secret Service
/// answered in this process, or when it cannot prompt: well past a
/// responsive service's answer, short of D-Bus's 25-second timeout an
/// unresponsive service costs per round trip.
const TIMEOUT: Duration = Duration::from_secs(15);
/// How long a `lookup` or `store` may take once the service answered in
/// this process: time to notice its unlock prompt and type the keyring's
/// password.
const PROMPT_TIMEOUT: Duration = Duration::from_mins(2);

/// A `secret-tool` run outlived [`TIMEOUT`]: the Secret Service does not
/// answer, so later calls fail at once.
static UNRESPONSIVE: AtomicBool = AtomicBool::new(false);

/// The Secret Service answered a `secret-tool` run in this process: a later
/// slow `lookup` or `store` waits on its unlock prompt, not on a service
/// that never answers.
static ANSWERED: AtomicBool = AtomicBool::new(false);

/// An AES-256 key.
type Key = [u8; 32];

/// Keys of the services [`encrypt`] or [`decrypt`] used, so the store is
/// consulted once per service and process. Held across the lookup, so
/// concurrent first uses create one key.
static KEYS: LazyLock<Mutex<HashMap<String, Key>>> = LazyLock::new(Mutex::default);

/// Runs `secret-tool` with `args`, feeding it `input`: its exit status and
/// output, within [`TIMEOUT`] (or [`PROMPT_TIMEOUT`]).
fn secret_tool(args: &[&str], input: Option<&[u8]>) -> Result<(bool, Vec<u8>, String), HostError> {
	let unresponsive = || {
		HostError::Failed(format!(
			"secret-tool: the Secret Service did not answer within {} s",
			TIMEOUT.as_secs()
		))
	};
	let operation = args.first().copied().unwrap_or_default();
	let _span = tracing::debug_span!("secret_tool", operation).entered();
	if UNRESPONSIVE.load(Ordering::Relaxed) {
		tracing::debug!("skipping secret-tool: the Secret Service did not answer before");
		return Err(unresponsive());
	}
	let started = std::time::Instant::now();
	let mut child = Command::new("secret-tool")
		.args(args)
		.stdin(if input.is_some() {
			Stdio::piped()
		} else {
			Stdio::null()
		})
		.stdout(Stdio::piped())
		.stderr(Stdio::piped())
		.spawn()
		.map_err(|err| {
			if err.kind() == std::io::ErrorKind::NotFound {
				tracing::debug!("secret-tool is not installed");
				HostError::Unsupported
			} else {
				tracing::warn!(error = %err, "cannot start secret-tool");
				HostError::Failed(format!("secret-tool: {err}"))
			}
		})?;
	// The pipes are fed and drained on a thread, so a tool that stops
	// reading or writing never holds this one past the timeout.
	let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
	let input = input.map(<[u8]>::to_vec);
	let (tx, rx) = crossbeam_channel::unbounded();
	let piped = std::thread::Builder::new()
		.name(String::from("stencil-secret-tool"))
		.spawn(move || {
			let fed = match (input, stdin) {
				(Some(input), Some(mut stdin)) => stdin.write_all(&input),
				_ => Ok(()),
			};
			let (mut out, mut err) = (Vec::new(), Vec::new());
			let read = fed
				.and_then(|()| stdout.map_or(Ok(0), |mut s| s.read_to_end(&mut out)))
				.and_then(|_| stderr.map_or(Ok(0), |mut s| s.read_to_end(&mut err)));
			let _ = tx.send(read.map(|_| (out, err)));
		});
	if let Err(err) = piped {
		tracing::warn!(error = %err, "cannot start the secret-tool pipe thread");
		let _ = child.kill();
		let _ = child.wait();
		return Err(HostError::Failed(format!("secret-tool: {err}")));
	}
	let prompts = ANSWERED.load(Ordering::Relaxed) && matches!(operation, "lookup" | "store");
	let timeout = if prompts { PROMPT_TIMEOUT } else { TIMEOUT };
	let Ok(piped) = rx.recv_timeout(timeout) else {
		let _ = child.kill();
		let _ = child.wait();
		if prompts {
			tracing::warn!(?timeout, "secret-tool timed out, the keyring was not unlocked");
			return Err(HostError::Locked(format!(
				"the keyring was not unlocked within {} s",
				timeout.as_secs()
			)));
		}
		tracing::warn!(?timeout, "secret-tool timed out, the service is unresponsive");
		UNRESPONSIVE.store(true, Ordering::Relaxed);
		return Err(unresponsive());
	};
	ANSWERED.store(true, Ordering::Relaxed);
	let status = child.wait();
	let (out, err) = piped.map_err(|err| {
		tracing::warn!(error = %err, "cannot talk to secret-tool");
		HostError::Failed(format!("secret-tool: {err}"))
	})?;
	let status = status.map_err(|err| {
		tracing::warn!(error = %err, "cannot wait for secret-tool");
		HostError::Failed(format!("secret-tool: {err}"))
	})?;
	tracing::debug!(status = %status, elapsed = ?started.elapsed(), "secret-tool finished");
	let error = String::from_utf8_lossy(&err).trim().to_owned();
	Ok((status.success(), out, error))
}

/// The secret stored for `service` + `account`, `None` when there is none.
pub fn get(service: &str, account: &str) -> Result<Option<Vec<u8>>, HostError> {
	if !ANSWERED.load(Ordering::Relaxed) && !exists(service, account)? {
		return Ok(None);
	}
	let (found, stored, error) =
		secret_tool(&["lookup", "service", service, "account", account], None)?;
	if !found {
		if !error.is_empty() {
			return Err(HostError::Failed(error));
		}
		// Nothing matches, or the item's keyring stayed locked.
		return if exists(service, account)? {
			Err(HostError::Locked(String::from("the keyring holding it is locked")))
		} else {
			Ok(None)
		};
	}
	Ok(Some(match stored.strip_prefix(MARKER.as_bytes()) {
		// `secret-tool` may end what it prints with a newline.
		Some(digits) => hex::decode(digits.trim_ascii()).ok_or_else(|| {
			HostError::Failed(format!("the secret of {service}/{account} is corrupt"))
		})?,
		None => stored,
	}))
}

/// Whether the Secret Service holds an item for `service` + `account`,
/// locked or not, asked without prompting to unlock it.
fn exists(service: &str, account: &str) -> Result<bool, HostError> {
	let (listed, items, error) =
		secret_tool(&["search", "service", service, "account", account], None)?;
	if listed {
		Ok(!items.is_empty())
	} else {
		Err(HostError::Failed(error))
	}
}

/// Stores `secret` for `service` + `account`, replacing any.
pub fn set(service: &str, account: &str, secret: &[u8]) -> Result<(), HostError> {
	let mut text = String::from(MARKER);
	hex::encode_into(secret, &mut text);
	let label = format!("--label={service}");
	let (stored, _, error) = secret_tool(
		&["store", &label, "service", service, "account", account],
		Some(text.as_bytes()),
	)?;
	if stored {
		Ok(())
	} else {
		Err(HostError::Failed(error))
	}
}

/// Deletes the secret for `service` + `account`; whether there was one.
pub fn delete(service: &str, account: &str) -> Result<bool, HostError> {
	let existed = get(service, account)?.is_some();
	if existed {
		let (cleared, _, error) =
			secret_tool(&["clear", "service", service, "account", account], None)?;
		if !cleared {
			return Err(HostError::Failed(error));
		}
	}
	Ok(existed)
}

/// `service`'s [`encrypt`] key, created when missing and `create`; `None`
/// when missing and not `create`.
fn key(service: &str, create: bool) -> Result<Option<Key>, HostError> {
	let mut keys = KEYS.lock();
	if let Some(key) = keys.get(service) {
		return Ok(Some(*key));
	}
	let key = match get(service, KEY_ACCOUNT)? {
		Some(stored) => Key::try_from(stored.as_slice()).map_err(|_| {
			HostError::Failed(format!("the {KEY_ACCOUNT} key of {service} is corrupt"))
		})?,
		None if create => {
			let mut key = Key::default();
			getrandom::fill(&mut key).map_err(|err| HostError::Failed(err.to_string()))?;
			set(service, KEY_ACCOUNT, &key)?;
			key
		},
		None => return Ok(None),
	};
	keys.insert(service.to_owned(), key);
	Ok(Some(key))
}

/// Encrypts `plain` with `service`'s key (created on first use).
pub fn encrypt(service: &str, plain: &[u8]) -> Result<Vec<u8>, HostError> {
	let key =
		key(service, true)?.ok_or_else(|| HostError::Failed(format!("no {KEY_ACCOUNT} key")))?;
	let mut nonce = [0; NONCE_LEN];
	getrandom::fill(&mut nonce).map_err(|err| HostError::Failed(err.to_string()))?;
	let mut sealed = Vec::with_capacity(OVERHEAD + plain.len());
	sealed.push(VERSION);
	sealed.extend_from_slice(&nonce);
	sealed.extend_from_slice(plain);
	let tag = Aes256Gcm::new(&key.into())
		.encrypt_inout_detached(&nonce.into(), &[VERSION], (&mut sealed[1 + NONCE_LEN..]).into())
		.map_err(|_| HostError::Failed("the message is too long to encrypt".into()))?;
	sealed.extend_from_slice(&tag);
	Ok(sealed)
}

/// Decrypts what [`encrypt`] returned for `service`.
pub fn decrypt(service: &str, cipher: &[u8]) -> Result<Vec<u8>, HostError> {
	let foreign = || HostError::Failed(FOREIGN.into());
	if cipher.len() < OVERHEAD || cipher[0] != VERSION {
		return Err(foreign());
	}
	let key = key(service, false)?.ok_or_else(foreign)?;
	let (nonce, rest) = cipher[1..].split_at(NONCE_LEN);
	let (body, tag) = rest.split_at(rest.len() - TAG_LEN);
	let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| foreign())?;
	let tag: [u8; TAG_LEN] = tag.try_into().map_err(|_| foreign())?;
	let mut plain = vec![0; body.len()];
	let buffer = InOutBuf::new(body, &mut plain).map_err(|_| foreign())?;
	Aes256Gcm::new(&key.into())
		.decrypt_inout_detached(&nonce.into(), &[VERSION], buffer, &tag.into())
		.map_err(|_| foreign())?;
	Ok(plain)
}
