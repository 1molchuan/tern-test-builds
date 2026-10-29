//! One QUIC connection over either transport: direct UDP ([`noq`]) or iroh
//! ([`Conn`]). Both are noq underneath, so streams are the same types;
//! [`BiStream`] makes one bidirectional stream a byte stream. How a
//! connection's packets travel: [`PathKind`].

use std::{
	io,
	net::SocketAddr,
	pin::Pin,
	task::{Context, Poll},
	time::Duration,
};

use noq::{ConnectionError, PathId, PathStats, RecvStream, SendStream, VarInt};
use rustls::{pki_types::CertificateDer, server::ParsedCertificate};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::{NodeId, tls::ed25519_key};

/// A connection, direct or over iroh.
#[derive(Clone, Debug)]
pub enum Conn {
	/// Straight to the host's UDP port.
	Direct(noq::Connection),
	/// Through iroh: hole-punched or relayed, to an endpoint id.
	Iroh(iroh::endpoint::Connection),
}

impl Conn {
	/// Opens a bidirectional stream.
	pub async fn open_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		match self {
			Self::Direct(conn) => conn.open_bi().await,
			Self::Iroh(conn) => conn.open_bi().await,
		}
	}

	/// Opens a unidirectional stream.
	pub async fn open_uni(&self) -> Result<SendStream, ConnectionError> {
		match self {
			Self::Direct(conn) => conn.open_uni().await,
			Self::Iroh(conn) => conn.open_uni().await,
		}
	}

	/// The next bidirectional stream the peer opens.
	pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		match self {
			Self::Direct(conn) => conn.accept_bi().await,
			Self::Iroh(conn) => conn.accept_bi().await,
		}
	}

	/// The next unidirectional stream the peer opens.
	pub async fn accept_uni(&self) -> Result<RecvStream, ConnectionError> {
		match self {
			Self::Direct(conn) => conn.accept_uni().await,
			Self::Iroh(conn) => conn.accept_uni().await,
		}
	}

	/// Closes the connection with an application `code` and `reason`.
	pub fn close(&self, code: u32, reason: &[u8]) {
		match self {
			Self::Direct(conn) => conn.close(VarInt::from_u32(code), reason),
			Self::Iroh(conn) => conn.close(VarInt::from_u32(code), reason),
		}
	}

	/// Why the connection closed, once it has.
	pub fn close_reason(&self) -> Option<ConnectionError> {
		match self {
			Self::Direct(conn) => conn.close_reason(),
			Self::Iroh(conn) => conn.close_reason(),
		}
	}

	/// The round-trip time of the path in use (direct: the one path; iroh:
	/// the selected one, relayed or direct).
	pub fn rtt(&self) -> Option<Duration> {
		match self {
			Self::Direct(conn) => conn.rtt(PathId::ZERO),
			Self::Iroh(conn) => conn
				.paths()
				.iter()
				.find(|p| p.is_selected())
				.map(|p| p.rtt()),
		}
	}

	/// The counters of the path in use (as [`Self::rtt`] picks it): its
	/// MTU, datagrams and bytes each way, congestion window, losses; for
	/// diagnosing a slow or lossy path.
	pub fn path_stats(&self) -> Option<PathStats> {
		match self {
			Self::Direct(conn) => conn.path_stats(PathId::ZERO),
			Self::Iroh(conn) => conn
				.paths()
				.iter()
				.find(|p| p.is_selected())
				.map(|p| p.stats()),
		}
	}

	/// An id that stays the connection's for its life (addresses and
	/// connection ids change): to tell connections apart.
	pub fn stable_id(&self) -> usize {
		match self {
			Self::Direct(conn) => conn.stable_id(),
			Self::Iroh(conn) => conn.stable_id(),
		}
	}

	/// How many UDP datagrams the connection has received, over every path
	/// it had: a count that stands still while the host is not heard.
	pub fn received(&self) -> u64 {
		match self {
			Self::Direct(conn) => conn.stats().udp_rx.datagrams,
			Self::Iroh(conn) => conn.stats().udp_rx.datagrams,
		}
	}

	/// How many stream frames the connection has received: a count that
	/// moves only while the host sends data, not keep-alives.
	pub fn streamed(&self) -> u64 {
		match self {
			Self::Direct(conn) => conn.stats().frame_rx.stream,
			Self::Iroh(conn) => conn.stats().frame_rx.stream,
		}
	}

	/// Fills `output` with TLS keying material for `label` (RFC 5705);
	/// false before the handshake completed.
	pub fn export_keying_material(&self, output: &mut [u8], label: &[u8], context: &[u8]) -> bool {
		match self {
			Self::Direct(conn) => conn.export_keying_material(output, label, context).is_ok(),
			Self::Iroh(conn) => conn.export_keying_material(output, label, context).is_ok(),
		}
	}

	/// Resolves once the connection is closed, with why.
	pub async fn closed(&self) -> ConnectionError {
		match self {
			Self::Direct(conn) => conn.closed().await,
			Self::Iroh(conn) => conn.closed().await,
		}
	}

	/// The ALPN protocol the handshake agreed on (`None` before it did, or
	/// without one).
	pub fn alpn(&self) -> Option<Vec<u8>> {
		match self {
			Self::Direct(conn) => {
				conn
					.handshake_data()?
					.downcast::<noq::crypto::rustls::HandshakeData>()
					.ok()?
					.protocol
			},
			Self::Iroh(conn) => Some(conn.alpn().to_vec()),
		}
	}

	/// The peer's UDP address: a direct connection's (its one path, the
	/// handshake's: direct connections open no others), or an iroh
	/// connection's while it is hole-punched. `None` through the relay or
	/// once the path is closed.
	pub fn remote_addr(&self) -> Option<SocketAddr> {
		match self {
			Self::Direct(conn) => conn.path(noq::PathId::ZERO)?.remote_address().ok(),
			Self::Iroh(conn) => {
				conn
					.paths()
					.iter()
					.find(|p| p.is_selected())
					.and_then(|p| match p.remote_addr() {
						iroh::TransportAddr::Ip(addr) => Some(*addr),
						_ => None,
					})
			},
		}
	}

	/// The path the connection's packets take now: an iroh connection is
	/// relayed until a selected path is a direct one.
	pub fn path(&self) -> PathKind {
		match self {
			Self::Direct(_) => PathKind::Direct,
			Self::Iroh(conn) => {
				let relayed = conn
					.paths()
					.iter()
					.find(|p| p.is_selected())
					.is_none_or(|p| p.is_relay());
				if relayed {
					PathKind::IrohRelay
				} else {
					PathKind::IrohDirect
				}
			},
		}
	}

	/// The peer node the handshake proved: an iroh connection's endpoint
	/// id, or the Ed25519 key of the certificate a direct peer presented
	/// (`None` without one, or for another kind of key).
	pub fn peer_node(&self) -> Option<NodeId> {
		match self {
			Self::Direct(conn) => {
				let certs = conn
					.peer_identity()?
					.downcast::<Vec<CertificateDer<'static>>>()
					.ok()?;
				let cert = ParsedCertificate::try_from(certs.first()?).ok()?;
				ed25519_key(cert.subject_public_key_info().as_ref())
			},
			Self::Iroh(conn) => Some(NodeId::from(conn.remote_id())),
		}
	}
}

/// One bidirectional stream as a single [`AsyncRead`] + [`AsyncWrite`].
///
/// So code written for a byte stream (a WebSocket or HTTP library) runs over
/// it unchanged: reads come from [`BiStream::recv`], writes go to
/// [`BiStream::send`].
#[derive(Debug)]
pub struct BiStream {
	/// The half written to.
	pub send: SendStream,
	/// The half read from.
	pub recv: RecvStream,
}

impl AsyncRead for BiStream {
	fn poll_read(
		self: Pin<&mut Self>,
		cx: &mut Context<'_>,
		buf: &mut ReadBuf<'_>,
	) -> Poll<io::Result<()>> {
		AsyncRead::poll_read(Pin::new(&mut self.get_mut().recv), cx, buf)
	}
}

impl AsyncWrite for BiStream {
	fn poll_write(
		self: Pin<&mut Self>,
		cx: &mut Context<'_>,
		buf: &[u8],
	) -> Poll<io::Result<usize>> {
		AsyncWrite::poll_write(Pin::new(&mut self.get_mut().send), cx, buf)
	}

	fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
		AsyncWrite::poll_flush(Pin::new(&mut self.get_mut().send), cx)
	}

	fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
		AsyncWrite::poll_shutdown(Pin::new(&mut self.get_mut().send), cx)
	}
}

/// The path a QUIC connection's packets take now: what `doctor` and status
/// output show per connection, and what a peer event reports on connect.
///
/// An iroh connection moves between [`IrohDirect`](Self::IrohDirect) and
/// [`IrohRelay`](Self::IrohRelay) as hole punching succeeds or a network
/// changes; a direct connection stays [`Direct`](Self::Direct).
///
/// Text (`Display`, `<&str>::from`): `direct`, `iroh-direct`, `iroh-relay`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum PathKind {
	/// UDP straight to an address the dialer named: LAN, public, Tailscale
	/// or Cloudflare Mesh.
	Direct,
	/// iroh, hole-punched to the peer's address.
	IrohDirect,
	/// iroh, through the relay server.
	IrohRelay,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn paths_are_named_in_kebab_case() {
		let names: Vec<&str> = [PathKind::Direct, PathKind::IrohDirect, PathKind::IrohRelay]
			.into_iter()
			.map(<&str>::from)
			.collect();
		assert_eq!(names, ["direct", "iroh-direct", "iroh-relay"]);
		assert_eq!(PathKind::IrohRelay.to_string(), "iroh-relay");
	}
}
