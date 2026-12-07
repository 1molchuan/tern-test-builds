//! What a node and the relay say over their link.
//!
//! The link is a
//! WebSocket at [`PATH`], over TLS in production. A node offers every
//! subprotocol ([`OFFER`]); the relay's `101` names the one the link speaks,
//! the highest it knows: [`PROTOCOL_V3`], else [`PROTOCOL_V2`], else
//! [`PROTOCOL`] (a relay deployed before v2). v2 is v1 plus
//! [`Frame::SendTo`]; v3 is v2 plus signaling ([`Frame::Signal`],
//! [`Frame::SignalFrom`], [`Frame::NoSignal`]).
//!
//! On either, the relay opens with [`Frame::Challenge`] and the node answers
//! with [`Frame::Auth`]. The node need not wait for [`Frame::Welcome`]: the
//! relay handles the messages the node sends behind its auth, in order, once
//! the auth checks out (a failed auth is answered with [`Frame::Closing`]),
//! so a dialing node sends its [`Frame::Connect`] right away. Frames in the
//! auth's own message, after it, are ignored.
//!
//! A route's datagrams go as [`Frame::Send`] on the route's id, which
//! [`Frame::Route`] tells the node. On a v2 link a node that has sent
//! [`Frame::Connect`] for a peer may send datagrams to it before that
//! answer arrives, as [`Frame::SendTo`]: the relay forwards them over the
//! route the connect made, and drops them when there is none
//! ([`Frame::NoPeer`] answered the connect). A dial's QUIC `Initial` then
//! leaves with its connect, a relay round trip sooner than over v1, where
//! the node holds a peer's first datagrams until the route's answer.
//!
//! On a v3 link a node may send a peer an opaque payload of at most
//! [`MAX_SIGNAL`] bytes ([`Frame::Signal`]) without a route: the relay
//! hands it to the peer with the sender's id and the address it sees the
//! sender at ([`Frame::SignalFrom`]) when the peer's link speaks v3, and
//! answers [`Frame::NoPeer`] when the peer has no link, [`Frame::NoSignal`]
//! when its link speaks an older version. What two nodes trade this way to
//! find a direct path is theirs.
//!
//! Each binary message carries one or more frames back to back: a type byte,
//! the body's length as a little-endian `u16`, the body. A reader skips frame
//! types it does not know, so later versions can add frames; a body too short
//! for its type, or a length that runs past the message, ends the link.
//!
//! A node proves its id by signing the relay's [`Frame::Challenge`] with its
//! Ed25519 key ([`challenge_proof`]): the relay sits behind a TLS terminator,
//! so nothing of the TLS session can bind the proof.
//!
//! The relay is the Go service in `apps/relay` (`GET /node`). Both sides
//! check themselves against the same vectors,
//! `apps/relay/testdata/node-frames.txt`.

use std::{
	net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
	time::Duration,
};

use bytes::{BufMut, BytesMut};
use stencil_i18n::tr;

use super::RelayIdentity;
use crate::NodeId;

/// The WebSocket subprotocol of v1, which every relay speaks.
pub const PROTOCOL: &str = "stencil-relay.v1";
/// The WebSocket subprotocol of v2: v1 and [`Frame::SendTo`].
pub const PROTOCOL_V2: &str = "stencil-relay.v2";
/// The WebSocket subprotocol of v3: v2 and signaling ([`Frame::Signal`]).
pub const PROTOCOL_V3: &str = "stencil-relay.v3";
/// What a node offers in its upgrade, the protocol it prefers first.
pub const OFFER: &str = "stencil-relay.v3, stencil-relay.v2, stencil-relay.v1";
/// The path a node upgrades at.
pub const PATH: &str = "/node";
/// The largest datagram a link carries: noq's largest UDP payload.
pub const MAX_DATAGRAM: usize = 65_527;
/// The largest datagram a [`Frame::SendTo`] carries: its body holds the
/// peer too, within a frame's `u16` length.
pub const MAX_SEND_TO: usize = 65_535 - 32;
/// The largest payload a [`Frame::Signal`] carries.
pub const MAX_SIGNAL: usize = 4096;
/// The largest WebSocket message either side accepts.
pub const MAX_MESSAGE: usize = 1 << 20;

/// What the challenge proof signs, ahead of the nonce.
const CHALLENGE_DOMAIN: &[u8] = b"stencil-relay v1 challenge";
/// A frame's type byte and body length.
const HEADER: usize = 3;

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
	/// Node → relay, v2 links only: [`super::Frame::SendTo`].
	pub const SEND_TO: u8 = 0x06;
	/// Node → relay, v3 links only: [`super::Frame::Signal`].
	pub const SIGNAL: u8 = 0x07;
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
	/// Relay → node, v3 links only: [`super::Frame::SignalFrom`].
	pub const SIGNAL_FROM: u8 = 0x89;
	/// Relay → node: [`super::Frame::NoSignal`].
	pub const NO_SIGNAL: u8 = 0x8a;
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
	/// Node → relay, on a v2 link: a datagram for `peer`, over the route
	/// the node's [`Frame::Connect`] for it made (sent before its
	/// [`Frame::Route`] arrives; dropped by the relay without a route).
	SendTo {
		/// The peer asked for.
		peer:     NodeId,
		/// The QUIC datagram (at most [`MAX_SEND_TO`] bytes).
		datagram: &'a [u8],
	},
	/// Node → relay, on a v3 link: an opaque payload for `peer`, routed or
	/// not ([`Frame::SignalFrom`] delivers it; [`Frame::NoPeer`] or
	/// [`Frame::NoSignal`] answers when it cannot).
	Signal {
		/// The node it is for.
		peer:    NodeId,
		/// What it says (at most [`MAX_SIGNAL`] bytes).
		payload: &'a [u8],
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
	/// Relay → node, on a v3 link: `peer`'s [`Frame::Signal`] to the node.
	SignalFrom {
		/// The node that sent it.
		peer:     NodeId,
		/// `peer`'s address as the relay sees it.
		observed: SocketAddr,
		/// What it says.
		payload:  &'a [u8],
	},
	/// Relay → node: `peer` has a link, but one that does not speak v3, so
	/// the node's [`Frame::Signal`] to it went nowhere.
	NoSignal {
		/// The node signaled.
		peer: NodeId,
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
			Self::SendTo { .. } => kind::SEND_TO,
			Self::Signal { .. } => kind::SIGNAL,
			Self::Challenge { .. } => kind::CHALLENGE,
			Self::Welcome { .. } => kind::WELCOME,
			Self::Route { .. } => kind::ROUTE,
			Self::NoPeer { .. } => kind::NO_PEER,
			Self::Recv { .. } => kind::RECV,
			Self::Pong(_) => kind::PONG,
			Self::Gone { .. } => kind::GONE,
			Self::Closing { .. } => kind::CLOSING,
			Self::SignalFrom { .. } => kind::SIGNAL_FROM,
			Self::NoSignal { .. } => kind::NO_SIGNAL,
		}
	}

	/// How many bytes [`Frame::encode`] appends.
	pub const fn encoded_len(&self) -> usize {
		HEADER
			+ match self {
				Self::Auth { .. } => 32 + 64,
				Self::Connect { .. }
				| Self::NoPeer { .. }
				| Self::NoSignal { .. }
				| Self::Challenge { .. } => 32,
				Self::Send { datagram, .. } | Self::Recv { datagram, .. } => 4 + datagram.len(),
				Self::SendTo { datagram, .. } => 32 + datagram.len(),
				Self::Signal { payload, .. } => 32 + payload.len(),
				Self::SignalFrom { observed, payload, .. } => 32 + addr_len(*observed) + payload.len(),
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
	/// When a frame's body exceeds a `u16`: a datagram longer than
	/// [`MAX_DATAGRAM`] ([`MAX_SEND_TO`] for [`Frame::SendTo`]; callers keep
	/// those, and signals past [`MAX_SIGNAL`], from getting here).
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
			Self::Connect { peer } | Self::NoPeer { peer } | Self::NoSignal { peer } => {
				out.put_slice(&peer.0);
			},
			Self::Send { route, datagram } | Self::Recv { route, datagram } => {
				out.put_u32_le(route);
				out.put_slice(datagram);
			},
			Self::SendTo { peer, datagram: payload } | Self::Signal { peer, payload } => {
				out.put_slice(&peer.0);
				out.put_slice(payload);
			},
			Self::SignalFrom { peer, observed, payload } => {
				out.put_slice(&peer.0);
				put_addr(out, observed);
				out.put_slice(payload);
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
	#[error("{}", tr!("relay_frame.truncated"))]
	Truncated,
	/// A frame's body is too short for its type, or malformed.
	#[error("{}", tr!("relay_frame.bad_body", kind = format!("{:#04x}", .kind)))]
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
		kind::SEND_TO => Frame::SendTo { peer: node(body)?, datagram: &body[32..] },
		kind::SIGNAL => Frame::Signal { peer: node(body)?, payload: &body[32..] },
		kind::SIGNAL_FROM => {
			let peer = node(body)?;
			let observed = get_addr(&body[32..]).ok_or(bad)?;
			let payload = &body[32 + addr_len(observed)..];
			Frame::SignalFrom { peer, observed, payload }
		},
		kind::NO_SIGNAL => Frame::NoSignal { peer: node(body)? },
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
pub const fn addr_len(addr: SocketAddr) -> usize {
	match addr {
		SocketAddr::V4(_) => 1 + 4 + 2,
		SocketAddr::V6(_) => 1 + 16 + 2,
	}
}

/// Appends `addr`: family (4 or 6), address, little-endian port.
pub fn put_addr(out: &mut BytesMut, addr: SocketAddr) {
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
pub fn get_addr(bytes: &[u8]) -> Option<SocketAddr> {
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

/// What the challenge proof signs: its domain and the nonce.
fn challenge_message(nonce: &[u8; 32]) -> [u8; CHALLENGE_DOMAIN.len() + 32] {
	let mut message = [0u8; CHALLENGE_DOMAIN.len() + 32];
	message[..CHALLENGE_DOMAIN.len()].copy_from_slice(CHALLENGE_DOMAIN);
	message[CHALLENGE_DOMAIN.len()..].copy_from_slice(nonce);
	message
}

/// `key`'s answer to the relay's challenge `nonce` ([`Frame::Auth`]).
pub fn challenge_proof(key: &RelayIdentity, nonce: &[u8; 32]) -> [u8; 64] {
	key.sign(&challenge_message(nonce))
}

/// Whether `sig` proves `node` over the challenge `nonce`: what the relay
/// checks (and `testing::relay`'s stand-in for it).
#[cfg(any(test, feature = "testing"))]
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
			Frame::SendTo { peer: id, datagram: &datagram[..MAX_SEND_TO] },
			Frame::Signal { peer: id, payload: &datagram[..MAX_SIGNAL] },
			Frame::Signal { peer: id, payload: &[] },
			Frame::Challenge { nonce: [1; 32] },
			Frame::Welcome { observed: v4 },
			Frame::Route { peer: id, route: u32::MAX, observed: v6 },
			Frame::NoPeer { peer: id },
			Frame::Recv { route: 5, datagram },
			Frame::Pong(1),
			Frame::Gone { route: 6 },
			Frame::Closing { reason: Reason::Replaced, retry_after: Duration::from_secs(30) },
			Frame::Closing { reason: Reason::Unknown(200), retry_after: Duration::ZERO },
			Frame::SignalFrom { peer: id, observed: v4, payload: &datagram[..MAX_SIGNAL] },
			Frame::SignalFrom { peer: id, observed: v6, payload: &[] },
			Frame::NoSignal { peer: id },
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

	/// A challenge proof checks out for its node over its nonce, not over
	/// another nonce, not for another node, and not as a bare signature of
	/// the nonce (the domain separates it from anything else the key
	/// signs).
	#[test]
	fn a_challenge_proof_binds_to_its_node_and_nonce() {
		let key = RelayIdentity::ephemeral().expect("key");
		let nonce = [5u8; 32];
		let sig = challenge_proof(&key, &nonce);
		assert!(check_challenge_proof(&key.id(), &nonce, &sig));
		assert!(!check_challenge_proof(&key.id(), &[6; 32], &sig), "another nonce");
		let stranger = RelayIdentity::ephemeral().expect("key");
		assert!(!check_challenge_proof(&stranger.id(), &nonce, &sig), "another node");
		assert!(!key.id().verifies(&nonce, &sig), "the domain is part of what is signed");
	}

	/// The wire vectors the relay (`apps/relay`, Go) checks too.
	const VECTORS: &str = include_str!("../../../../apps/relay/testdata/node-frames.txt");

	/// `frame` as the vectors write it.
	fn describe(frame: &Frame<'_>) -> String {
		let hex = |bytes: &[u8]| {
			if bytes.is_empty() {
				String::from("-")
			} else {
				stencil_encoding::hex::encode(bytes)
			}
		};
		match *frame {
			Frame::Auth { node, sig } => format!("auth node={} sig={}", hex(&node.0), hex(&sig)),
			Frame::Connect { peer } => format!("connect peer={}", hex(&peer.0)),
			Frame::Send { route, datagram } => {
				format!("send route={route} datagram={}", hex(datagram))
			},
			Frame::Ping(n) => format!("ping n={n}"),
			Frame::Release { route } => format!("release route={route}"),
			Frame::SendTo { peer, datagram } => {
				format!("send-to peer={} datagram={}", hex(&peer.0), hex(datagram))
			},
			Frame::Challenge { nonce } => format!("challenge nonce={}", hex(&nonce)),
			Frame::Welcome { observed } => format!("welcome observed={observed}"),
			Frame::Route { peer, route, observed } => {
				format!("route peer={} route={route} observed={observed}", hex(&peer.0))
			},
			Frame::NoPeer { peer } => format!("no-peer peer={}", hex(&peer.0)),
			Frame::Recv { route, datagram } => {
				format!("recv route={route} datagram={}", hex(datagram))
			},
			Frame::Pong(n) => format!("pong n={n}"),
			Frame::Gone { route } => format!("gone route={route}"),
			Frame::Closing { reason, retry_after } => {
				format!("closing reason={} retry_ms={}", reason.code(), retry_after.as_millis())
			},
			Frame::Signal { peer, payload } => {
				format!("signal peer={} payload={}", hex(&peer.0), hex(payload))
			},
			Frame::SignalFrom { peer, observed, payload } => format!(
				"signal-from peer={} observed={observed} payload={}",
				hex(&peer.0),
				hex(payload)
			),
			Frame::NoSignal { peer } => format!("no-signal peer={}", hex(&peer.0)),
		}
	}

	/// What `message` reads as, written as the vectors write it.
	fn read_back(message: &[u8]) -> String {
		let read: Vec<String> = frames(message)
			.map(|frame| match frame {
				Ok(frame) => describe(&frame),
				Err(ProtoError::Truncated) => String::from("!truncated"),
				Err(ProtoError::Body { kind }) => format!("!body={kind:02x}"),
			})
			.collect();
		read.join("; ").replace("; !", " !")
	}

	/// The message the frames described by `text` encode to.
	fn encode_described(text: &str) -> Vec<u8> {
		let mut out = BytesMut::new();
		for described in text.split("; ") {
			let (kind, fields) = described.split_once(' ').expect("a kind and its fields");
			let fields: std::collections::HashMap<&str, &str> = fields
				.split(' ')
				.map(|field| field.split_once('=').expect("name=value"))
				.collect();
			let field = |name: &str| {
				*fields
					.get(name)
					.unwrap_or_else(|| panic!("{name} in {text}"))
			};
			let bytes = |name: &str| match field(name) {
				"-" => Vec::new(),
				hex => stencil_encoding::hex::decode(hex.as_bytes()).expect("hex"),
			};
			let array = |name: &str| -> [u8; 32] { bytes(name).try_into().expect("32 bytes") };
			let number = |name: &str| field(name).parse::<u64>().expect("a number");
			let word = |name: &str| u32::try_from(number(name)).expect("a u32");
			let addr = |name: &str| field(name).parse::<SocketAddr>().expect("an address");
			let datagram = if fields.contains_key("datagram") {
				bytes("datagram")
			} else {
				Vec::new()
			};
			let payload = if fields.contains_key("payload") {
				bytes("payload")
			} else {
				Vec::new()
			};
			let frame = match kind {
				"auth" => Frame::Auth {
					node: NodeId(array("node")),
					sig:  bytes("sig").try_into().expect("64 bytes"),
				},
				"connect" => Frame::Connect { peer: NodeId(array("peer")) },
				"send" => Frame::Send { route: word("route"), datagram: &datagram },
				"ping" => Frame::Ping(number("n")),
				"release" => Frame::Release { route: word("route") },
				"send-to" => Frame::SendTo { peer: NodeId(array("peer")), datagram: &datagram },
				"signal" => Frame::Signal { peer: NodeId(array("peer")), payload: &payload },
				"signal-from" => Frame::SignalFrom {
					peer:     NodeId(array("peer")),
					observed: addr("observed"),
					payload:  &payload,
				},
				"no-signal" => Frame::NoSignal { peer: NodeId(array("peer")) },
				"challenge" => Frame::Challenge { nonce: array("nonce") },
				"welcome" => Frame::Welcome { observed: addr("observed") },
				"route" => Frame::Route {
					peer:     NodeId(array("peer")),
					route:    word("route"),
					observed: addr("observed"),
				},
				"no-peer" => Frame::NoPeer { peer: NodeId(array("peer")) },
				"recv" => Frame::Recv { route: word("route"), datagram: &datagram },
				"pong" => Frame::Pong(number("n")),
				"gone" => Frame::Gone { route: word("route") },
				"closing" => Frame::Closing {
					reason:      Reason::from_code(u8::try_from(number("reason")).expect("a u8")),
					retry_after: Duration::from_millis(number("retry_ms")),
				},
				other => panic!("unknown frame kind {other}"),
			};
			frame.encode(&mut out);
		}
		out.to_vec()
	}

	/// Every vector holds here as it does in the relay: `both` vectors
	/// encode to their bytes and read back as their frames, `read` vectors
	/// read as written (skips, longer bodies, errors), and the `proof`
	/// vector's seed gives its node and signature, which checks out over
	/// its nonce and not with a bit flipped.
	#[test]
	fn the_shared_wire_vectors_hold() {
		let mut checked = 0;
		for line in VECTORS
			.lines()
			.filter(|line| !line.starts_with('#') && !line.is_empty())
		{
			let fields: Vec<&str> = line.split(" | ").collect();
			let [name, use_, hex, reads, _description] = fields[..] else {
				panic!("five fields: {line}");
			};
			match use_ {
				"both" | "read" => {
					let message = stencil_encoding::hex::decode(hex.as_bytes()).expect("hex");
					assert_eq!(read_back(&message), reads, "{name} reads back");
					if use_ == "both" {
						assert_eq!(encode_described(reads), message, "{name} encodes");
					}
				},
				"proof" => {
					let fields: std::collections::HashMap<&str, &str> = reads
						.strip_prefix("proof ")
						.expect("a proof")
						.split(' ')
						.map(|field| field.split_once('=').expect("name=value"))
						.collect();
					let decode =
						|name: &str| stencil_encoding::hex::decode(fields[name].as_bytes()).expect("hex");
					let seed: [u8; 32] = decode("seed").try_into().expect("32 bytes");
					let node: [u8; 32] = decode("node").try_into().expect("32 bytes");
					let nonce: [u8; 32] = decode("nonce").try_into().expect("32 bytes");
					let sig: [u8; 64] = decode("sig").try_into().expect("64 bytes");
					let key = RelayIdentity::from_seed(&seed);
					assert_eq!(key.id(), NodeId(node), "{name}: the seed's node");
					assert_eq!(challenge_proof(&key, &nonce), sig, "{name}: the signature");
					assert!(check_challenge_proof(&key.id(), &nonce, &sig));
					let mut flipped = sig;
					flipped[0] ^= 1;
					assert!(!check_challenge_proof(&key.id(), &nonce, &flipped));
				},
				other => panic!("{name}: unknown use {other}"),
			}
			checked += 1;
		}
		assert!(checked >= 40, "the vectors were read: {checked}");
	}
}
