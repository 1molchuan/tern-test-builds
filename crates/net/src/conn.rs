//! One QUIC connection ([`Conn`]), straight to a peer's UDP address or
//! through the relay ([`PathKind`]); [`BiStream`] makes one bidirectional
//! stream a byte stream.

use std::{
	fmt, io,
	net::SocketAddr,
	pin::Pin,
	sync::Arc,
	task::{Context, Poll},
	time::Duration,
};

use noq::{ConnectionError, PathId, PathStats, RecvStream, SendStream, VarInt};
use rustls::{pki_types::CertificateDer, server::ParsedCertificate};
use tokio::{
	io::{AsyncRead, AsyncWrite, ReadBuf},
	sync::watch,
};

use crate::{NodeId, relay, tls::ed25519_key};

/// A QUIC connection: direct, or relayed when its peer's address is a
/// relayed peer's synthetic one ([`relay::is_relayed`]).
///
/// A connection made through [`crate::direct::Direct`] may hold several
/// paths (the relayed one, direct ones found later) and moves between them
/// as one is selected ([`Conn::path`], [`Conn::path_changes`]); one made
/// from a bare noq connection ([`From`]) follows its handshake's path.
#[derive(Clone)]
pub struct Conn {
	/// The noq connection.
	quic:  noq::Connection,
	/// Which path carries it.
	paths: Arc<PathState>,
}

/// The path carrying a connection now ([`Conn::path_changes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivePath {
	/// Direct or through the relay.
	pub kind:      PathKind,
	/// The peer's UDP address on it (`None` through the relay: a relayed
	/// peer's synthetic address means nothing outside this process).
	pub addr:      Option<SocketAddr>,
	/// Its round trip when it was selected.
	pub rtt:       Option<Duration>,
	/// The path.
	pub(crate) id: PathId,
}

impl ActivePath {
	/// Path `id` of `quic` as it is now.
	pub(crate) fn of(quic: &noq::Connection, id: PathId) -> Self {
		let remote = quic.path(id).and_then(|path| path.remote_address().ok());
		let relayed = remote.is_some_and(relay::is_relayed);
		Self {
			kind: if relayed {
				PathKind::Relayed
			} else {
				PathKind::Direct
			},
			addr: remote.filter(|_| !relayed),
			rtt: quic.rtt(id),
			id,
		}
	}
}

/// Which path carries a connection, shared by its handles and the task
/// that selects it.
pub struct PathState {
	/// Whether a task selects the path (else it is the handshake's, read
	/// each time).
	live:          bool,
	/// The selected path.
	pub active:    watch::Sender<ActivePath>,
	/// Set once the application authorised the peer
	/// ([`Conn::advertise_direct`]).
	pub advertise: watch::Sender<bool>,
}

impl PathState {
	/// The state of a connection whose path a task selects, starting on
	/// `active`.
	pub fn live(active: ActivePath) -> Self {
		Self {
			live:      true,
			active:    watch::channel(active).0,
			advertise: watch::channel(false).0,
		}
	}

	/// The state of a connection on its handshake's path.
	fn fixed(quic: &noq::Connection) -> Self {
		let active = ActivePath::of(quic, PathId::ZERO);
		Self {
			live:      false,
			active:    watch::channel(active).0,
			advertise: watch::channel(false).0,
		}
	}
}

impl From<noq::Connection> for Conn {
	fn from(quic: noq::Connection) -> Self {
		let paths = Arc::new(PathState::fixed(&quic));
		Self { quic, paths }
	}
}

impl fmt::Debug for Conn {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Conn")
			.field("id", &self.quic.stable_id())
			.field("path", &self.active())
			.finish()
	}
}

impl Conn {
	/// `quic` with the path state `paths` a task keeps.
	pub(crate) const fn with_paths(quic: noq::Connection, paths: Arc<PathState>) -> Self {
		Self { quic, paths }
	}

	/// Its path state, which a weak handle keeps beside the connection's.
	pub(crate) const fn path_state(&self) -> &Arc<PathState> {
		&self.paths
	}

	/// The path carrying the connection now.
	pub fn active(&self) -> ActivePath {
		if self.paths.live {
			*self.paths.active.borrow()
		} else {
			ActivePath::of(&self.quic, PathId::ZERO)
		}
	}

	/// A receiver of the path carrying the connection, which changes as
	/// direct paths validate and fall silent (a connection on its
	/// handshake's path never changes it).
	pub fn path_changes(&self) -> watch::Receiver<ActivePath> {
		self.paths.active.subscribe()
	}

	/// Tells the connection's direct-path task that the peer is authorised:
	/// the acceptor advertises its candidates from now on. What an
	/// accepting application calls after its own authentication; nothing
	/// for a connection without such a task.
	pub fn advertise_direct(&self) {
		self.paths.advertise.send_replace(true);
	}

	/// The noq connection, for what this type does not wrap.
	pub const fn quic(&self) -> &noq::Connection {
		&self.quic
	}

	/// Opens a bidirectional stream.
	pub async fn open_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		self.quic.open_bi().await
	}

	/// Opens a unidirectional stream.
	pub async fn open_uni(&self) -> Result<SendStream, ConnectionError> {
		self.quic.open_uni().await
	}

	/// The next bidirectional stream the peer opens.
	pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
		self.quic.accept_bi().await
	}

	/// The next unidirectional stream the peer opens.
	pub async fn accept_uni(&self) -> Result<RecvStream, ConnectionError> {
		self.quic.accept_uni().await
	}

	/// Closes the connection with an application `code` and `reason`.
	pub fn close(&self, code: u32, reason: &[u8]) {
		self.quic.close(VarInt::from_u32(code), reason);
	}

	/// Why the connection closed, once it has.
	pub fn close_reason(&self) -> Option<ConnectionError> {
		self.quic.close_reason()
	}

	/// The round-trip time of the path carrying the connection.
	pub fn rtt(&self) -> Option<Duration> {
		self.quic.rtt(self.active().id)
	}

	/// The counters of the path carrying the connection: its MTU,
	/// datagrams and bytes each way, congestion window, losses; for
	/// diagnosing a slow or lossy path.
	pub fn path_stats(&self) -> Option<PathStats> {
		self.quic.path_stats(self.active().id)
	}

	/// An id that stays the connection's for its life (addresses and
	/// connection ids change): to tell connections apart.
	pub fn stable_id(&self) -> usize {
		self.quic.stable_id()
	}

	/// How many datagrams the connection has received: a count that stands
	/// still while the peer is not heard.
	pub fn received(&self) -> u64 {
		self.quic.stats().udp_rx.datagrams
	}

	/// How many stream frames the connection has received: a count that
	/// moves only while the peer sends data, not keep-alives.
	pub fn streamed(&self) -> u64 {
		self.quic.stats().frame_rx.stream
	}

	/// Fills `output` with TLS keying material for `label` (RFC 5705);
	/// false before the handshake completed.
	pub fn export_keying_material(&self, output: &mut [u8], label: &[u8], context: &[u8]) -> bool {
		self
			.quic
			.export_keying_material(output, label, context)
			.is_ok()
	}

	/// Resolves once the connection is closed, with why.
	pub async fn closed(&self) -> ConnectionError {
		self.quic.closed().await
	}

	/// The ALPN protocol the handshake agreed on (`None` before it did, or
	/// without one).
	pub fn alpn(&self) -> Option<Vec<u8>> {
		self
			.quic
			.handshake_data()?
			.downcast::<noq::crypto::rustls::HandshakeData>()
			.ok()?
			.protocol
	}

	/// The peer's UDP address on the path carrying the connection; `None`
	/// through the relay (a relayed peer's synthetic address means nothing
	/// outside this process) or once the path is closed.
	pub fn remote_addr(&self) -> Option<SocketAddr> {
		self.active().addr
	}

	/// The path the connection's packets take now: through the relay when
	/// its peer's address is a synthetic one, else direct.
	pub fn path(&self) -> PathKind {
		self.active().kind
	}

	/// The peer node the handshake proved: the Ed25519 key of the
	/// certificate the peer presented (`None` without one, or for another
	/// kind of key).
	pub fn peer_node(&self) -> Option<NodeId> {
		let certs = self
			.quic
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
