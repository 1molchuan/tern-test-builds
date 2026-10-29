//! What a node and the relay say over their link.
//!
//! The link is a
//! WebSocket (subprotocol [`PROTOCOL`] at [`PATH`]) over TLS. Each binary
//! message carries one or more frames back to back: a type byte, the body's
//! length as a little-endian `u16`, the body. A reader skips frame types it
//! does not know, so later versions can add frames; a body too short for its
//! type, or a length that runs past the message, ends the link.
//!
//! A node proves its id one of two ways: an Ed25519 signature over keying
//! material exported from the link's TLS session, in the upgrade request
//! ([`AUTH_HEADER`], no extra round trip), or, when that is missing or does
//! not check out (a TLS-terminating proxy between them exports other
//! material), a signature over the relay's [`Frame::Challenge`].

use std::{
	net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
	time::Duration,
};

use bytes::{BufMut, BytesMut};
use stencil_encoding::base64::{Engine as _, STANDARD_NO_PAD};

use super::RelayIdentity;
use crate::NodeId;

/// The WebSocket subprotocol both sides speak.
pub const PROTOCOL: &str = "stencil-relay.v1";
/// The path a node upgrades at.
pub const PATH: &str = "/relay";
/// The upgrade request's header carrying the exporter proof
/// ([`exporter_proof`]).
pub const AUTH_HEADER: &str = "stencil-relay-auth";
/// The TLS exporter label of the fast-path proof.
pub const EXPORTER_LABEL: &[u8] = b"stencil-relay v1";
/// How many bytes of keying material the fast path exports: 32 signed,
/// 16 sent along so the relay can tell a different TLS session from a
/// forged signature.
pub const EXPORTED: usize = 48;
/// The largest datagram a link carries: noq's largest UDP payload.
pub const MAX_DATAGRAM: usize = 65_527;
/// The largest WebSocket message either side accepts.
pub const MAX_MESSAGE: usize = 1 << 20;
/// What a writer packs into one message at most, before it sends it.
#[cfg(feature = "relay-server")]
pub const BATCH: usize = 64 * 1024;

/// What the exporter proof signs, ahead of the keying material.
const EXPORTER_DOMAIN: &[u8] = b"stencil-relay v1 exporter";
/// What the challenge proof signs, ahead of the nonce.
const CHALLENGE_DOMAIN: &[u8] = b"stencil-relay v1 challenge";
/// A frame's type byte and body length.
const HEADER: usize = 3;
/// The exporter proof's bytes: node id, signature, keying material suffix.
const PROOF: usize = 32 + 64 + 16;

/// The frame types.
mod kind {
	/// Node → relay: [`super::Frame::Auth`].
	pub const AUTH: u8 = 0x01;
	/// Node → relay: [`super::Frame::Connect`].
	pub const CONNECT: u8 = 0x02;
	/// Node → relay: [`super::Frame::Send`].
	pub const SEND: u8 = 0x03;
	/// Node → relay: [`super::Frame::Ping`].
	pub const PING: u8 = 0x04;
	/// Node → relay: [`super::Frame::Release`].
	pub const RELEASE: u8 = 0x05;
	/// Relay → node: [`super::Frame::Challenge`].
	pub const CHALLENGE: u8 = 0x81;
	/// Relay → node: [`super::Frame::Welcome`].
	pub const WELCOME: u8 = 0x82;
	/// Relay → node: [`super::Frame::Route`].
	pub const ROUTE: u8 = 0x83;
	/// Relay → node: [`super::Frame::NoPeer`].
	pub const NO_PEER: u8 = 0x84;
	/// Relay → node: [`super::Frame::Recv`].
	pub const RECV: u8 = 0x85;
	/// Relay → node: [`super::Frame::Pong`].
	pub const PONG: u8 = 0x86;
	/// Relay → node: [`super::Frame::Gone`].
	pub const GONE: u8 = 0x87;
	/// Relay → node: [`super::Frame::Closing`].
	pub const CLOSING: u8 = 0x88;
}

/// Why the relay ends a link ([`Frame::Closing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum Reason {
	/// A newer link registered the same node.
	Replaced,
	/// The relay is restarting.
	Restarting,
	/// Too many registrations or links from the node's network.
	Limited,
	/// The node broke the protocol (or failed to prove its id).
	Protocol,
	/// The relay's admission refused the node.
	Refused,
	/// A reason a later version added.
	Unknown(u8),
}

impl Reason {
	/// Its code on the wire.
	const fn code(self) -> u8 {
		match self {
			Self::Replaced => 1,
			Self::Restarting => 2,
			Self::Limited => 3,
			Self::Protocol => 4,
			Self::Refused => 5,
			Self::Unknown(code) => code,
		}
	}

	/// The reason `code` names.
	const fn from_code(code: u8) -> Self {
		match code {
			1 => Self::Replaced,
			2 => Self::Restarting,
			3 => Self::Limited,
			4 => Self::Protocol,
			5 => Self::Refused,
			code => Self::Unknown(code),
		}
	}
}

/// One frame, borrowing its datagram from the message it came in or goes
/// out with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Frame<'a> {
	/// Node → relay: the answer to [`Frame::Challenge`]
	/// ([`challenge_proof`]).
	Auth {
		/// The node claimed.
		node: NodeId,
		/// Its signature over the challenge.
		sig:  [u8; 64],
	},
	/// Node → relay: a route to `peer`, please ([`Frame::Route`] or
	/// [`Frame::NoPeer`] answers).
	Connect {
		/// The node to reach.
		peer: NodeId,
	},
	/// Node → relay: a datagram for the route's peer.
	Send {
		/// The route, as this link knows it.
		route:    u32,
		/// The QUIC datagram.
		datagram: &'a [u8],
	},
	/// Node → relay: is the link alive? ([`Frame::Pong`] answers.)
	Ping(u64),
	/// Node → relay: the node no longer needs the route.
	Release {
		/// The route.
		route: u32,
	},
	/// Relay → node: prove your id over this nonce ([`Frame::Auth`]).
	Challenge {
		/// Fresh for this link.
		nonce: [u8; 32],
	},
	/// Relay → node: registered.
	Welcome {
		/// The node's address as the relay sees it.
		observed: SocketAddr,
	},
	/// Relay → node: a route to `peer`, on the node's request or because
	/// `peer` asked for one to the node.
	Route {
		/// The other end.
		peer:     NodeId,
		/// The route's id on this link.
		route:    u32,
		/// `peer`'s address as the relay sees it (for a later direct path).
		observed: SocketAddr,
	},
	/// Relay → node: `peer` has no link to this relay.
	NoPeer {
		/// The node asked for.
		peer: NodeId,
	},
	/// Relay → node: a datagram from the route's peer.
	Recv {
		/// The route, as this link knows it.
		route:    u32,
		/// The QUIC datagram.
		datagram: &'a [u8],
	},
	/// Relay → node: the answer to [`Frame::Ping`], with its number.
	Pong(u64),
	/// Relay → node: the route ended (its peer's link went, or it idled).
	Gone {
		/// The route.
		route: u32,
	},
	/// Relay → node: the relay ends this link.
	Closing {
		/// Why.
		reason:      Reason,
		/// How long the node should wait before it registers again.
		retry_after: Duration,
	},
}

impl Frame<'_> {
	/// Its type byte.
	const fn kind(&self) -> u8 {
		match self {
			Self::Auth { .. } => kind::AUTH,
			Self::Connect { .. } => kind::CONNECT,
			Self::Send { .. } => kind::SEND,
			Self::Ping(_) => kind::PING,
			Self::Release { .. } => kind::RELEASE,
			Self::Challenge { .. } => kind::CHALLENGE,
			Self::Welcome { .. } => kind::WELCOME,
			Self::Route { .. } => kind::ROUTE,
			Self::NoPeer { .. } => kind::NO_PEER,
			Self::Recv { .. } => kind::RECV,
			Self::Pong(_) => kind::PONG,
			Self::Gone { .. } => kind::GONE,
			Self::Closing { .. } => kind::CLOSING,
		}
	}

	/// How many bytes [`Frame::encode`] appends.
	pub const fn encoded_len(&self) -> usize {
		HEADER
			+ match self {
				Self::Auth { .. } => 32 + 64,
				Self::Connect { .. } | Self::NoPeer { .. } | Self::Challenge { .. } => 32,
				Self::Send { datagram, .. } | Self::Recv { datagram, .. } => 4 + datagram.len(),
				Self::Ping(_) | Self::Pong(_) => 8,
				Self::Release { .. } | Self::Gone { .. } => 4,
				Self::Welcome { observed } => addr_len(*observed),
				Self::Route { observed, .. } => 32 + 4 + addr_len(*observed),
				Self::Closing { .. } => 1 + 4,
			}
	}

	/// Appends the frame to `out`.
	///
	/// # Panics
	/// When a datagram is longer than [`MAX_DATAGRAM`] (callers drop those
	/// before they get here).
	pub fn encode(&self, out: &mut BytesMut) {
		let body = self.encoded_len() - HEADER;
		let body = u16::try_from(body).expect("a frame body within MAX_DATAGRAM fits a u16");
		out.reserve(self.encoded_len());
		out.put_u8(self.kind());
		out.put_u16_le(body);
		match *self {
			Self::Auth { node, sig } => {
				out.put_slice(&node.0);
				out.put_slice(&sig);
			},
			Self::Connect { peer } | Self::NoPeer { peer } => out.put_slice(&peer.0),
			Self::Send { route, datagram } | Self::Recv { route, datagram } => {
				out.put_u32_le(route);
				out.put_slice(datagram);
			},
			Self::Ping(n) | Self::Pong(n) => out.put_u64_le(n),
			Self::Release { route } | Self::Gone { route } => out.put_u32_le(route),
			Self::Challenge { nonce } => out.put_slice(&nonce),
			Self::Welcome { observed } => put_addr(out, observed),
			Self::Route { peer, route, observed } => {
				out.put_slice(&peer.0);
				out.put_u32_le(route);
				put_addr(out, observed);
			},
			Self::Closing { reason, retry_after } => {
				out.put_u8(reason.code());
				out.put_u32_le(u32::try_from(retry_after.as_millis()).unwrap_or(u32::MAX));
			},
		}
	}
}

/// Why a message could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProtoError {
	/// A frame's header or body runs past the message.
	#[error("a relay frame runs past the end of its message")]
	Truncated,
	/// A frame's body is too short for its type, or malformed.
	#[error("relay frame type {kind:#04x} has a malformed body")]
	Body {
		/// The frame's type byte.
		kind: u8,
	},
}

/// The frames in `message`, in order; frame types this version does not
/// know are skipped. After an error the iterator ends.
pub const fn frames(message: &[u8]) -> Frames<'_> {
	Frames { rest: message }
}

/// The frames of one message ([`frames`]).
#[derive(Debug)]
pub struct Frames<'a> {
	/// What is left to read.
	rest: &'a [u8],
}

impl<'a> Iterator for Frames<'a> {
	type Item = Result<Frame<'a>, ProtoError>;

	fn next(&mut self) -> Option<Self::Item> {
		loop {
			let (&kind, rest) = self.rest.split_first()?;
			let parsed = rest
				.split_first_chunk::<2>()
				.and_then(|(len, rest)| rest.split_at_checked(usize::from(u16::from_le_bytes(*len))));
			let Some((body, rest)) = parsed else {
				self.rest = &[];
				return Some(Err(ProtoError::Truncated));
			};
			self.rest = rest;
			match decode(kind, body) {
				Ok(Some(frame)) => return Some(Ok(frame)),
				Ok(None) => {},
				Err(error) => {
					self.rest = &[];
					return Some(Err(error));
				},
			}
		}
	}
}

/// The frame of type `kind` with `body`; `None` for a type this version
/// does not know. Bodies may be longer than their type needs (a later
/// version's additions), never shorter.
fn decode(kind: u8, body: &[u8]) -> Result<Option<Frame<'_>>, ProtoError> {
	let bad = ProtoError::Body { kind };
	let node = |bytes: &[u8]| bytes.first_chunk::<32>().map(|id| NodeId(*id)).ok_or(bad);
	let word = |bytes: &[u8]| {
		bytes
			.first_chunk::<4>()
			.map(|w| u32::from_le_bytes(*w))
			.ok_or(bad)
	};
	let long = |bytes: &[u8]| {
		bytes
			.first_chunk::<8>()
			.map(|w| u64::from_le_bytes(*w))
			.ok_or(bad)
	};
	let frame = match kind {
		kind::AUTH => {
			let node = node(body)?;
			let sig = body
				.get(32..96)
				.and_then(|sig| sig.first_chunk::<64>())
				.ok_or(bad)?;
			Frame::Auth { node, sig: *sig }
		},
		kind::CONNECT => Frame::Connect { peer: node(body)? },
		kind::NO_PEER => Frame::NoPeer { peer: node(body)? },
		kind::SEND | kind::RECV => {
			let route = word(body)?;
			let datagram = &body[4..];
			if kind == kind::SEND {
				Frame::Send { route, datagram }
			} else {
				Frame::Recv { route, datagram }
			}
		},
		kind::PING => Frame::Ping(long(body)?),
		kind::PONG => Frame::Pong(long(body)?),
		kind::RELEASE => Frame::Release { route: word(body)? },
		kind::GONE => Frame::Gone { route: word(body)? },
		kind::CHALLENGE => Frame::Challenge { nonce: *body.first_chunk::<32>().ok_or(bad)? },
		kind::WELCOME => Frame::Welcome { observed: get_addr(body).ok_or(bad)? },
		kind::ROUTE => {
			let peer = node(body)?;
			let route = word(&body[32..])?;
			let observed = get_addr(&body[36..]).ok_or(bad)?;
			Frame::Route { peer, route, observed }
		},
		kind::CLOSING => {
			let (&code, rest) = body.split_first().ok_or(bad)?;
			let millis = word(rest)?;
			Frame::Closing {
				reason:      Reason::from_code(code),
				retry_after: Duration::from_millis(u64::from(millis)),
			}
		},
		_ => return Ok(None),
	};
	Ok(Some(frame))
}

/// The bytes `addr` takes on the wire: its family, address and port.
const fn addr_len(addr: SocketAddr) -> usize {
	match addr {
		SocketAddr::V4(_) => 1 + 4 + 2,
		SocketAddr::V6(_) => 1 + 16 + 2,
	}
}

/// Appends `addr`: family (4 or 6), address, little-endian port.
fn put_addr(out: &mut BytesMut, addr: SocketAddr) {
	match addr.ip() {
		IpAddr::V4(ip) => {
			out.put_u8(4);
			out.put_slice(&ip.octets());
		},
		IpAddr::V6(ip) => {
			out.put_u8(6);
			out.put_slice(&ip.octets());
		},
	}
	out.put_u16_le(addr.port());
}

/// The address at the start of `bytes` ([`put_addr`]).
fn get_addr(bytes: &[u8]) -> Option<SocketAddr> {
	let (&family, rest) = bytes.split_first()?;
	let (ip, rest) = match family {
		4 => {
			let (ip, rest) = rest.split_first_chunk::<4>()?;
			(IpAddr::V4(Ipv4Addr::from(*ip)), rest)
		},
		6 => {
			let (ip, rest) = rest.split_first_chunk::<16>()?;
			(IpAddr::V6(Ipv6Addr::from(*ip)), rest)
		},
		_ => return None,
	};
	let port = u16::from_le_bytes(*rest.first_chunk::<2>()?);
	Some(SocketAddr::new(ip, port))
}

/// What the exporter proof signs: its domain and the first 32 bytes of
/// the keying material.
fn exporter_message(material: &[u8; EXPORTED]) -> [u8; EXPORTER_DOMAIN.len() + 32] {
	let mut message = [0u8; EXPORTER_DOMAIN.len() + 32];
	message[..EXPORTER_DOMAIN.len()].copy_from_slice(EXPORTER_DOMAIN);
	message[EXPORTER_DOMAIN.len()..].copy_from_slice(&material[..32]);
	message
}

/// What the challenge proof signs: its domain and the nonce.
fn challenge_message(nonce: &[u8; 32]) -> [u8; CHALLENGE_DOMAIN.len() + 32] {
	let mut message = [0u8; CHALLENGE_DOMAIN.len() + 32];
	message[..CHALLENGE_DOMAIN.len()].copy_from_slice(CHALLENGE_DOMAIN);
	message[CHALLENGE_DOMAIN.len()..].copy_from_slice(nonce);
	message
}

/// The [`AUTH_HEADER`] value proving `key`'s node over the link's exported
/// keying `material` ([`EXPORTER_LABEL`], no context, [`EXPORTED`]
/// bytes): base64 of the id, the signature and the material's last 16
/// bytes.
pub fn exporter_proof(key: &RelayIdentity, material: &[u8; EXPORTED]) -> String {
	let mut proof = [0u8; PROOF];
	proof[..32].copy_from_slice(&key.id().0);
	proof[32..96].copy_from_slice(&key.sign(&exporter_message(material)));
	proof[96..].copy_from_slice(&material[32..]);
	STANDARD_NO_PAD.encode(proof)
}

/// The node an [`AUTH_HEADER`] value proves, given the relay's own
/// exported `material`; `None` when it is malformed, was made over another
/// TLS session (a proxy in between) or its signature fails.
#[cfg(any(test, feature = "relay-server"))]
pub fn check_exporter_proof(header: &[u8], material: &[u8; EXPORTED]) -> Option<NodeId> {
	let proof = STANDARD_NO_PAD.decode(header).ok()?;
	let proof: &[u8; PROOF] = proof.as_slice().try_into().ok()?;
	if proof[96..] != material[32..] {
		return None;
	}
	let node = NodeId(*proof.first_chunk::<32>()?);
	let sig = proof[32..96].first_chunk::<64>()?;
	node
		.verifies(&exporter_message(material), sig)
		.then_some(node)
}

/// `key`'s answer to the relay's challenge `nonce` ([`Frame::Auth`]).
pub fn challenge_proof(key: &RelayIdentity, nonce: &[u8; 32]) -> [u8; 64] {
	key.sign(&challenge_message(nonce))
}

/// Whether `sig` proves `node` over the challenge `nonce`.
#[cfg(any(test, feature = "relay-server"))]
pub fn check_challenge_proof(node: &NodeId, nonce: &[u8; 32], sig: &[u8; 64]) -> bool {
	node.verifies(&challenge_message(nonce), sig)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every frame, once.
	fn every_frame(datagram: &[u8]) -> Vec<Frame<'_>> {
		let id = NodeId([7; 32]);
		let v4 = SocketAddr::from(([203, 0, 113, 9], 4433));
		let v6 = SocketAddr::from(([0x2001, 0xdb8, 0, 0, 0, 0, 0, 1], 443));
		vec![
			Frame::Auth { node: id, sig: [9; 64] },
			Frame::Connect { peer: id },
			Frame::Send { route: 3, datagram },
			Frame::Ping(u64::MAX),
			Frame::Release { route: 4 },
			Frame::Challenge { nonce: [1; 32] },
			Frame::Welcome { observed: v4 },
			Frame::Route { peer: id, route: u32::MAX, observed: v6 },
			Frame::NoPeer { peer: id },
			Frame::Recv { route: 5, datagram },
			Frame::Pong(1),
			Frame::Gone { route: 6 },
			Frame::Closing { reason: Reason::Replaced, retry_after: Duration::from_secs(30) },
			Frame::Closing { reason: Reason::Unknown(200), retry_after: Duration::ZERO },
		]
	}

	/// Every frame comes back as it went, several to a message, and its
	/// encoding is as long as [`Frame::encoded_len`] says.
	#[test]
	fn every_frame_reads_back_as_written() {
		let datagram = vec![0xab; MAX_DATAGRAM];
		let sent = every_frame(&datagram);
		let mut message = BytesMut::new();
		for frame in &sent {
			let before = message.len();
			frame.encode(&mut message);
			assert_eq!(message.len() - before, frame.encoded_len(), "{frame:?}");
		}
		let read: Vec<_> = frames(&message).collect::<Result<_, _>>().expect("frames");
		assert_eq!(read, sent);
	}

	/// A frame cut anywhere reads as truncated, and nothing after it is
	/// read.
	#[test]
	fn a_cut_message_reads_as_truncated() {
		let mut message = BytesMut::new();
		Frame::Ping(1).encode(&mut message);
		Frame::Route {
			peer:     NodeId([1; 32]),
			route:    1,
			observed: "[::1]:1".parse().expect("addr"),
		}
		.encode(&mut message);
		for cut in 12..message.len() {
			let read: Vec<_> = frames(&message[..cut]).collect();
			assert_eq!(read, [Ok(Frame::Ping(1)), Err(ProtoError::Truncated)], "cut at {cut}");
		}
	}

	/// A frame type this version does not know is skipped; a known type
	/// with too short a body is an error, a longer one is read.
	#[test]
	fn unknown_frames_are_skipped_and_short_bodies_refused() {
		let message = [0x7f, 2, 0, 0xaa, 0xbb, kind::PING, 9, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0xff];
		let read: Vec<_> = frames(&message).collect();
		assert_eq!(read, [Ok(Frame::Ping(5))]);
		let short = [kind::CONNECT, 31, 0]
			.iter()
			.copied()
			.chain([0; 31])
			.collect::<Vec<_>>();
		let read: Vec<_> = frames(&short).collect();
		assert_eq!(read, [Err(ProtoError::Body { kind: kind::CONNECT })]);
		let bad_family = [kind::WELCOME, 7, 0, 5, 1, 2, 3, 4, 0, 0];
		let read: Vec<_> = frames(&bad_family).collect();
		assert_eq!(read, [Err(ProtoError::Body { kind: kind::WELCOME })]);
	}

	/// The exporter proof checks out over the same material, not over
	/// material from another TLS session, and not for another key; a
	/// challenge proof is no exporter proof and the other way round.
	#[test]
	fn proofs_bind_to_their_material_and_purpose() {
		let key = RelayIdentity::ephemeral().expect("key");
		let material = [3u8; EXPORTED];
		let header = exporter_proof(&key, &material);
		assert_eq!(check_exporter_proof(header.as_bytes(), &material), Some(key.id()));
		let mut other = material;
		other[0] ^= 1;
		assert_eq!(check_exporter_proof(header.as_bytes(), &other), None, "signed material");
		let mut suffix = material;
		suffix[40] ^= 1;
		assert_eq!(check_exporter_proof(header.as_bytes(), &suffix), None, "another session");
		assert_eq!(check_exporter_proof(b"!!", &material), None, "malformed");

		let nonce = [5u8; 32];
		let sig = challenge_proof(&key, &nonce);
		assert!(check_challenge_proof(&key.id(), &nonce, &sig));
		assert!(!check_challenge_proof(&key.id(), &[6; 32], &sig), "another nonce");
		let stranger = RelayIdentity::ephemeral().expect("key");
		assert!(!check_challenge_proof(&stranger.id(), &nonce, &sig), "another node");
		let mut as_exporter = [0u8; EXPORTED];
		as_exporter[..32].copy_from_slice(&nonce);
		assert!(
			!key.id().verifies(&exporter_message(&as_exporter), &sig),
			"a challenge answer does not pass as an exporter proof"
		);
	}
}
