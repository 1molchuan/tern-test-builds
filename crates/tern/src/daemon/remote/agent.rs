//! A minimal `ssh-agent` client (the agent protocol's list-identities and
//! sign requests) over the socket `ssh_config`'s `IdentityAgent` names, else
//! `$SSH_AUTH_SOCK` (on Windows, when unset, the OpenSSH agent's pipe), so
//! keys the agent holds (including
//! passphrase-protected and hardware-backed ones) can answer challenges
//! without Tern ever seeing them.

use std::{
	io::{self, Read, Write},
	path::PathBuf,
	time::Duration,
};

use super::ssh_config::{HostConfig, IdentityAgent};
use crate::daemon::transport::Stream;

/// `SSH2_AGENTC_REQUEST_IDENTITIES`.
const REQUEST_IDENTITIES: u8 = 11;
/// `SSH2_AGENT_IDENTITIES_ANSWER`.
const IDENTITIES_ANSWER: u8 = 12;
/// `SSH2_AGENTC_SIGN_REQUEST`.
const SIGN_REQUEST: u8 = 13;
/// `SSH2_AGENT_SIGN_RESPONSE`.
const SIGN_RESPONSE: u8 = 14;
/// Sign-request flag: RSA keys sign with SHA-512 (what SSHSIG requires).
pub(super) const RSA_SHA2_512: u32 = 4;
/// The largest agent message accepted.
const MAX_MESSAGE: usize = 256 << 10;

/// Where the Windows OpenSSH agent service listens.
#[cfg(windows)]
const WINDOWS_AGENT: &str = r"\\.\pipe\openssh-ssh-agent";

/// The agent's socket for a host `config`ured as it is: its
/// `IdentityAgent` (none when that is `none`), else `$SSH_AUTH_SOCK`, else
/// on Windows the OpenSSH agent service's pipe.
pub(super) fn socket(config: &HostConfig) -> Option<PathBuf> {
	let env = |name: &str| {
		std::env::var_os(name)
			.filter(|s| !s.is_empty())
			.map(PathBuf::from)
	};
	let set = match &config.agent {
		Some(IdentityAgent::Off) => return None,
		Some(IdentityAgent::Path(path)) => return Some(path.clone()),
		Some(IdentityAgent::Env(name)) => env(name),
		None => env("SSH_AUTH_SOCK"),
	};
	#[cfg(windows)]
	{
		set.or_else(|| Some(PathBuf::from(WINDOWS_AGENT)))
	}
	#[cfg(not(windows))]
	{
		set
	}
}

/// A connection to the agent.
pub(super) struct Agent(Stream);

impl Agent {
	/// Connects to the agent on `socket` ([`socket`]).
	///
	/// # Errors
	/// When nothing answers there.
	pub(super) fn connect(socket: &std::path::Path) -> io::Result<Self> {
		let stream = Stream::connect(socket)?;
		stream.set_read_timeout(Some(Duration::from_secs(30)))?;
		Ok(Self(stream))
	}

	/// The agent's keys: each public key blob (SSH wire encoding) and its
	/// comment.
	///
	/// # Errors
	/// When the agent fails or answers garbage.
	pub(super) fn identities(&mut self) -> io::Result<Vec<(Vec<u8>, String)>> {
		let reply = self.request(&[REQUEST_IDENTITIES])?;
		let mut r = Cursor::new(&reply);
		if r.u8()? != IDENTITIES_ANSWER {
			return Err(garbage());
		}
		let count = r.u32()?;
		(0..count)
			.map(|_| {
				let blob = r.string()?.to_vec();
				let comment = String::from_utf8_lossy(r.string()?).into_owned();
				Ok((blob, comment))
			})
			.collect()
	}

	/// Has the agent sign `data` with the key whose blob is `key`; returns
	/// the signature blob (algorithm name and signature, SSH encoded).
	///
	/// # Errors
	/// When the agent refuses (the key is gone, the user declined a
	/// confirmation) or fails.
	pub(super) fn sign(&mut self, key: &[u8], data: &[u8], flags: u32) -> io::Result<Vec<u8>> {
		let mut message = vec![SIGN_REQUEST];
		put_string(&mut message, key);
		put_string(&mut message, data);
		message.extend_from_slice(&flags.to_be_bytes());
		let reply = self.request(&message)?;
		let mut r = Cursor::new(&reply);
		if r.u8()? != SIGN_RESPONSE {
			return Err(io::Error::new(io::ErrorKind::PermissionDenied, "the agent refused to sign"));
		}
		Ok(r.string()?.to_vec())
	}

	/// Sends one message and reads the answer.
	fn request(&mut self, message: &[u8]) -> io::Result<Vec<u8>> {
		let _span = tracing::debug_span!("ssh_agent_request", bytes = message.len()).entered();
		let len = u32::try_from(message.len()).map_err(|_| io::Error::other("message too large"))?;
		let mut frame = len.to_be_bytes().to_vec();
		frame.extend_from_slice(message);
		self.0.write_all(&frame)?;
		let mut len = [0; 4];
		self.0.read_exact(&mut len)?;
		let len = u32::from_be_bytes(len) as usize;
		if len > MAX_MESSAGE {
			return Err(garbage());
		}
		let mut reply = vec![0; len];
		self.0.read_exact(&mut reply)?;
		Ok(reply)
	}
}

/// Splits an SSH signature blob into its algorithm name and signature
/// bytes.
///
/// # Errors
/// When the blob is not two SSH strings.
pub(super) fn split_signature(blob: &[u8]) -> io::Result<(String, Vec<u8>)> {
	let mut r = Cursor::new(blob);
	let algorithm = String::from_utf8(r.string()?.to_vec()).map_err(|_| garbage())?;
	let signature = r.string()?.to_vec();
	Ok((algorithm, signature))
}

/// A malformed agent message.
fn garbage() -> io::Error {
	io::Error::new(io::ErrorKind::InvalidData, "malformed ssh-agent message")
}

/// Appends an SSH string (big-endian `u32` length, then the bytes).
fn put_string(out: &mut Vec<u8>, bytes: &[u8]) {
	out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_be_bytes());
	out.extend_from_slice(bytes);
}

/// Reads SSH-encoded values.
struct Cursor<'a> {
	/// The message.
	buf: &'a [u8],
	/// Read position.
	at:  usize,
}

impl<'a> Cursor<'a> {
	/// Reads from the start of `buf`.
	const fn new(buf: &'a [u8]) -> Self {
		Self { buf, at: 0 }
	}

	/// The next `n` bytes.
	fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
		let end = self
			.at
			.checked_add(n)
			.filter(|&e| e <= self.buf.len())
			.ok_or_else(garbage)?;
		let out = &self.buf[self.at..end];
		self.at = end;
		Ok(out)
	}

	/// One byte.
	fn u8(&mut self) -> io::Result<u8> {
		Ok(self.take(1)?[0])
	}

	/// A big-endian `u32`.
	fn u32(&mut self) -> io::Result<u32> {
		Ok(u32::from_be_bytes(self.take(4)?.try_into().map_err(|_| garbage())?))
	}

	/// An SSH string.
	fn string(&mut self) -> io::Result<&'a [u8]> {
		let len = self.u32()? as usize;
		self.take(len)
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn signature_blobs_split_into_algorithm_and_bytes() {
		let mut blob = Vec::new();
		put_string(&mut blob, b"ssh-ed25519");
		put_string(&mut blob, &[1, 2, 3]);
		assert_eq!(
			split_signature(&blob).expect("splits"),
			(String::from("ssh-ed25519"), vec![1, 2, 3])
		);
		assert!(split_signature(&blob[..blob.len() - 1]).is_err(), "truncated");
	}
}
