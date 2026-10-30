//! One QUIC connection ([`Conn`]), straight to a peer's UDP address or
//! through the relay ([`PathKind`]); [`BiStream`] makes one bidirectional
//! stream a byte stream.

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

use crate::{NodeId, relay, tls::ed25519_key};

/// A QUIC connection: direct, or relayed when its peer's address is a
/// relayed peer's synthetic one ([`relay::is_relayed`]).
///
/// Connections open one path (the handshake's) and keep it: a relayed
/// connection's synthetic address never changes while its relay routes
/// come and go, a direct one's moves only with the peer's NAT.
#[derive(Clone, Debug)]
pub struct Conn(noq::Connection);

impl From<noq::Connection> for Conn {
	fn from(conn: noq::Connection) -> Self {
		Self(conn)
	}
}

impl Conn {
	/// The noq connection, for what this type does not wrap.
	pub const fn quic(&self) -> &noq::Connection {
		&self.0
	}

	/// Opens a bidirectional stream.
	pub async fn open_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		self.0.open_bi().await
	}

	/// Opens a unidirectional stream.
	pub async fn open_uni(&self) -> Result<SendStream, ConnectionError> {
		self.0.open_uni().await
	}

	/// The next bidirectional stream the peer opens.
	pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		self.0.accept_bi().await
	}

	/// The next unidirectional stream the peer opens.
	pub async fn accept_uni(&self) -> Result<RecvStream, ConnectionError> {
		self.0.accept_uni().await
	}

	/// Closes the connection with an application `code` and `reason`.
	pub fn close(&self, code: u32, reason: &[u8]) {
		self.0.close(VarInt::from_u32(code), reason);
	}

	/// Why the connection closed, once it has.
	pub fn close_reason(&self) -> Option<ConnectionError> {
		self.0.close_reason()
	}

	/// The round-trip time of the connection's path.
	pub fn rtt(&self) -> Option<Duration> {
		self.0.rtt(PathId::ZERO)
	}

	/// The counters of the connection's path: its MTU, datagrams and bytes
	/// each way, congestion window, losses; for diagnosing a slow or lossy
	/// path.
	pub fn path_stats(&self) -> Option<PathStats> {
		self.0.path_stats(PathId::ZERO)
	}

	/// An id that stays the connection's for its life (addresses and
	/// connection ids change): to tell connections apart.
	pub fn stable_id(&self) -> usize {
		self.0.stable_id()
	}

	/// How many datagrams the connection has received: a count that stands
	/// still while the peer is not heard.
	pub fn received(&self) -> u64 {
		self.0.stats().udp_rx.datagrams
	}

	/// How many stream frames the connection has received: a count that
	/// moves only while the peer sends data, not keep-alives.
	pub fn streamed(&self) -> u64 {
		self.0.stats().frame_rx.stream
	}

	/// Fills `output` with TLS keying material for `label` (RFC 5705);
	/// false before the handshake completed.
	pub fn export_keying_material(&self, output: &mut [u8], label: &[u8], context: &[u8]) -> bool {
		self
			.0
			.export_keying_material(output, label, context)
			.is_ok()
	}

	/// Resolves once the connection is closed, with why.
	pub async fn closed(&self) -> ConnectionError {
		self.0.closed().await
	}

	/// The ALPN protocol the handshake agreed on (`None` before it did, or
	/// without one).
	pub fn alpn(&self) -> Option<Vec<u8>> {
		self
			.0
			.handshake_data()?
			.downcast::<noq::crypto::rustls::HandshakeData>()
			.ok()?
			.protocol
	}

	/// The peer's UDP address (its one path, the handshake's); `None`
	/// through the relay (a relayed peer's synthetic address means nothing
	/// outside this process) or once the path is closed.
	pub fn remote_addr(&self) -> Option<SocketAddr> {
		self.path_addr().filter(|addr| !relay::is_relayed(*addr))
	}

	/// The path the connection's packets take: through the relay when its
	/// peer's address is a synthetic one, else direct.
	pub fn path(&self) -> PathKind {
		if self.path_addr().is_some_and(relay::is_relayed) {
			PathKind::Relayed
		} else {
			PathKind::Direct
		}
	}

	/// The peer's address on the connection's path, synthetic or not.
	fn path_addr(&self) -> Option<SocketAddr> {
		self.0.path(PathId::ZERO)?.remote_address().ok()
	}

	/// The peer node the handshake proved: the Ed25519 key of the
	/// certificate the peer presented (`None` without one, or for another
	/// kind of key).
	pub fn peer_node(&self) -> Option<NodeId> {
		let certs = self
			.0
			.peer_identity()?
			.downcast::<Vec<CertificateDer<'static>>>()
			.ok()?;
		let cert = ParsedCertificate::try_from(certs.first()?).ok()?;
		ed25519_key(cert.subject_public_key_info().as_ref())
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

/// The path a QUIC connection's packets take: what `doctor` and status
/// output show per connection, and what a peer event reports on connect.
///
/// Text (`Display`, `<&str>::from`): `direct`, `relayed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "kebab-case")]
pub enum PathKind {
	/// UDP straight to an address the dialer named: LAN, public, Tailscale
	/// or Cloudflare Mesh.
	Direct,
	/// Through the Stencil relay (the node's relay link).
	Relayed,
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn paths_are_named_in_kebab_case() {
		let names: Vec<&str> = [PathKind::Direct, PathKind::Relayed]
			.into_iter()
			.map(<&str>::from)
			.collect();
		assert_eq!(names, ["direct", "relayed"]);
		assert_eq!(PathKind::Relayed.to_string(), "relayed");
	}
}
