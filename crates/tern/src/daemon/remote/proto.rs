//! The authentication handshake on the control stream, and framing for
//! QUIC streams.
//!
//! Before authentication only [`ClientMsg`] and [`ServerMsg`] travel, as
//! JSON in the daemon's frame format (`u32` length, payload) capped at
//! [`MAX_AUTH_FRAME`]:
//!
//! 1. client → [`ClientMsg::Hello`]: protocol version, the user to act as,
//!    whether to try Tailscale, the SSH public keys it can sign with, and the
//!    chain it already carries;
//! 2. server → [`ServerMsg::Challenge`] (sign with key `key`), or straight
//!    [`ServerMsg::Accepted`] (Tailscale) or [`ServerMsg::Denied`];
//! 3. client → [`ClientMsg::Proof`]: an SSHSIG over
//!    [`super::auth::transcript`];
//! 4. server → `Accepted` with the identity chain, or `Denied`.
//!
//! From then on the control stream carries [`wire`](crate::daemon::wire)
//! frames; each server-opened unidirectional stream starts with the `u64`
//! id of the pane or screen sharing session it carries
//! ([`read_stream_header`]).

use std::io;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};

use crate::daemon::identity::{Hop, Identity};

/// The handshake's version.
pub(super) const VERSION: u32 = 1;
/// The largest frame accepted before authentication completes.
pub(super) const MAX_AUTH_FRAME: usize = 64 << 10;

/// What a client says before it is authenticated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub(super) enum ClientMsg {
	/// The opening.
	Hello {
		/// [`VERSION`].
		version:   u32,
		/// The local user to act as; the policy's default when `None`.
		user:      Option<String>,
		/// Try the peer's Tailscale identity first.
		tailscale: bool,
		/// SSH public keys (OpenSSH format) the client can sign with.
		keys:      Vec<String>,
		/// The chain the client already carries (claimed).
		prior:     Vec<Hop>,
	},
	/// The signature the challenge asked for.
	Proof {
		/// An SSHSIG in PEM.
		signature: String,
	},
}

/// What the server answers before the client is authenticated.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "type")]
pub(super) enum ServerMsg {
	/// Sign [`super::auth::transcript`] with offered key `key`.
	Challenge {
		/// Fresh random bytes.
		nonce: [u8; 32],
		/// Index into the hello's `keys`.
		key:   u32,
		/// The user the proof is for (the default when the hello named
		/// none).
		user:  String,
	},
	/// Authenticated: the daemon protocol starts.
	Accepted {
		/// The chain, as the daemon records it.
		identity: Identity,
	},
	/// Not authenticated; the connection closes.
	Denied {
		/// A reason safe to tell an unauthenticated peer.
		reason: String,
	},
}

/// Reads one frame of at most `max` bytes.
///
/// # Errors
/// When the stream fails or ends, or the frame is larger than `max`.
#[tracing::instrument(level = "trace", skip_all, name = "quic_read")]
pub(super) async fn read_frame(
	r: &mut (impl AsyncRead + Unpin),
	max: usize,
) -> io::Result<Vec<u8>> {
	let len = usize::try_from(r.read_u32_le().await?).unwrap_or(usize::MAX);
	if len > max {
		return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too large"));
	}
	let mut payload = vec![0; len];
	r.read_exact(&mut payload).await?;
	Ok(payload)
}

/// Writes one frame.
///
/// # Errors
/// When the stream fails.
#[tracing::instrument(level = "trace", skip_all, name = "quic_write", fields(bytes = payload.len()))]
pub(super) async fn write_frame(
	w: &mut (impl AsyncWrite + Unpin),
	payload: &[u8],
) -> io::Result<()> {
	let len = u32::try_from(payload.len()).map_err(|_| io::Error::other("frame too large"))?;
	let mut frame = Vec::with_capacity(payload.len() + 4);
	frame.extend_from_slice(&len.to_le_bytes());
	frame.extend_from_slice(payload);
	w.write_all(&frame).await
}

/// Reads one handshake message.
///
/// # Errors
/// When the stream fails, or the frame is too large or not a message.
pub(super) async fn read_msg<T: for<'de> Deserialize<'de>>(
	r: &mut (impl AsyncRead + Unpin),
) -> io::Result<T> {
	let payload = read_frame(r, MAX_AUTH_FRAME).await?;
	serde_json::from_slice(&payload).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Writes one handshake message.
///
/// # Errors
/// When the stream fails.
pub(super) async fn write_msg(
	w: &mut (impl AsyncWrite + Unpin),
	msg: &impl Serialize,
) -> io::Result<()> {
	let payload = serde_json::to_vec(msg).map_err(io::Error::other)?;
	write_frame(w, &payload).await
}

/// Reads the pane or screen sharing session id a reply stream starts with.
///
/// # Errors
/// When the stream ends first.
pub(super) async fn read_stream_header(r: &mut (impl AsyncRead + Unpin)) -> io::Result<u64> {
	r.read_u64_le().await
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::daemon::identity::Method;

	#[tokio::test(flavor = "current_thread")]
	async fn handshake_messages_round_trip_and_big_frames_are_refused() {
		let messages = [
			ClientMsg::Hello {
				version:   VERSION,
				user:      Some(String::from("root")),
				tailscale: true,
				keys:      vec![String::from("ssh-ed25519 AAAA me")],
				prior:     vec![Hop::new("me", Method::Local, "", "laptop", "me")],
			},
			ClientMsg::Proof { signature: String::from("-----BEGIN SSH SIGNATURE-----") },
		];
		for message in messages {
			let mut buf = Vec::new();
			write_msg(&mut buf, &message).await.expect("write");
			let back: ClientMsg = read_msg(&mut buf.as_slice()).await.expect("read");
			assert_eq!(back, message);
		}
		let challenge = ServerMsg::Challenge { nonce: [7; 32], key: 1, user: String::from("me") };
		let mut buf = Vec::new();
		write_msg(&mut buf, &challenge).await.expect("write");
		assert_eq!(
			read_msg::<ServerMsg>(&mut buf.as_slice())
				.await
				.expect("read"),
			challenge
		);
		let mut huge = Vec::new();
		write_frame(&mut huge, &vec![b' '; MAX_AUTH_FRAME + 1])
			.await
			.expect("write");
		assert!(
			read_msg::<ServerMsg>(&mut huge.as_slice()).await.is_err(),
			"pre-auth frames are capped"
		);
	}
}
