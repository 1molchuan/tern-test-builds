//! The node endpoint's socket ([`Mux`]): its UDP socket and its relay
//! link, as one socket noq sends to and receives from.
//!
//! Datagrams for a
//! relayed peer's synthetic address ([`super::is_relayed`]) go to the
//! relay link, one per GSO segment; everything else goes out the UDP socket
//! as noq's own Tokio socket sends it (GSO and GRO kept). Relayed datagrams
//! come up with their peer's synthetic address. Errors other than a full
//! socket buffer are logged and the datagram dropped, as noq's own socket
//! does: an error returned to noq would end the connection.

use std::{
	fmt,
	future::Future,
	io::{self, IoSliceMut},
	net::SocketAddr,
	num::NonZeroUsize,
	pin::Pin,
	sync::Arc,
	task::{Context, Poll, ready},
	time::{Duration, Instant},
};

use futures_core::Stream as _;
use noq::{
	AsyncUdpSocket, UdpSender,
	udp::{RecvMeta, Transmit, UdpSocketState},
};
use tokio::io::Interest;

use super::{RelayLink, is_relayed, link::Relayed};
use crate::direct::Permits;

/// How often a failing UDP send is logged at most.
const LOG_EVERY: Duration = Duration::from_secs(60);

/// What a [`Mux`] and its senders share of the UDP socket.
#[derive(Clone)]
struct Udp {
	/// The socket, registered with Tokio.
	io:    Arc<tokio::net::UdpSocket>,
	/// noq's state for it (GSO, GRO, ECN, MTU options).
	state: Arc<UdpSocketState>,
}

/// The node endpoint's socket: UDP and, when the node has a relay, its
/// link.
pub struct Mux {
	/// The UDP socket.
	udp:         Udp,
	/// The relay link, and the stream of what it received.
	relay:       Option<(RelayLink, Pin<Box<flume::r#async::RecvStream<'static, Relayed>>>)>,
	/// Whether the relay is read first next time (they alternate, so
	/// neither starves the other).
	relay_first: bool,
	/// Where an endpoint that serves may send direct datagrams; what it
	/// hears is told to them.
	permits:     Option<Arc<Permits>>,
}

impl Mux {
	/// The socket over `socket` (bound, not yet registered with Tokio) and
	/// `relay`.
	///
	/// # Errors
	/// When noq cannot set the socket's options or Tokio cannot register
	/// it.
	pub(crate) fn new(
		socket: std::net::UdpSocket,
		relay: Option<RelayLink>,
		permits: Option<Arc<Permits>>,
	) -> io::Result<Self> {
		let state = Arc::new(UdpSocketState::new((&socket).into())?);
		let io = Arc::new(tokio::net::UdpSocket::from_std(socket)?);
		let relay = relay.map(|link| {
			let stream = Box::pin(link.inbound().into_stream());
			(link, stream)
		});
		Ok(Self { udp: Udp { io, state }, relay, relay_first: false, permits })
	}

	/// Fills `bufs` and `meta` from the UDP socket, or registers to be woken.
	fn poll_udp(
		&self,
		cx: &mut Context<'_>,
		bufs: &mut [IoSliceMut<'_>],
		meta: &mut [RecvMeta],
	) -> Poll<io::Result<usize>> {
		let Udp { io, state } = &self.udp;
		loop {
			ready!(io.poll_recv_ready(cx))?;
			match io.try_io(Interest::READABLE, || state.recv((&**io).into(), bufs, meta)) {
				Ok(count) => {
					if let Some(permits) = &self.permits {
						let now = Instant::now();
						let mut last = None;
						for got in &meta[..count] {
							if last != Some(got.addr) {
								permits.heard(got.addr, now);
								last = Some(got.addr);
							}
						}
					}
					return Poll::Ready(Ok(count));
				},
				Err(error) if error.kind() == io::ErrorKind::WouldBlock => {},
				Err(error) => return Poll::Ready(Err(error)),
			}
		}
	}

	/// Fills `bufs` and `meta` with relayed datagrams, one each, or
	/// registers to be woken.
	fn poll_relay(
		&mut self,
		cx: &mut Context<'_>,
		bufs: &mut [IoSliceMut<'_>],
		meta: &mut [RecvMeta],
	) -> Poll<usize> {
		let Some((_, stream)) = &mut self.relay else {
			return Poll::Pending;
		};
		let mut filled = 0;
		for (buf, meta) in bufs.iter_mut().zip(meta.iter_mut()) {
			let Poll::Ready(Some(relayed)) = stream.as_mut().poll_next(cx) else {
				break;
			};
			let len = relayed.datagram.len().min(buf.len());
			buf[..len].copy_from_slice(&relayed.datagram[..len]);
			let mut got = RecvMeta::default();
			got.addr = relayed.from;
			got.len = len;
			got.stride = len;
			*meta = got;
			filled += 1;
		}
		if filled == 0 {
			Poll::Pending
		} else {
			Poll::Ready(filled)
		}
	}
}

impl fmt::Debug for Mux {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Mux")
			.field("udp", &self.udp.io)
			.field("relay", &self.relay.is_some())
			.finish_non_exhaustive()
	}
}

impl AsyncUdpSocket for Mux {
	fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
		Box::pin(MuxSender {
			udp:        self.udp.clone(),
			relay:      self.relay.as_ref().map(|(link, _)| link.clone()),
			permits:    self.permits.clone(),
			writable:   None,
			last_error: None,
		})
	}

	fn poll_recv(
		&mut self,
		cx: &mut Context<'_>,
		bufs: &mut [IoSliceMut<'_>],
		meta: &mut [RecvMeta],
	) -> Poll<io::Result<usize>> {
		self.relay_first = !self.relay_first;
		if self.relay_first {
			if let Poll::Ready(count) = self.poll_relay(cx, bufs, meta) {
				return Poll::Ready(Ok(count));
			}
			return self.poll_udp(cx, bufs, meta);
		}
		if let Poll::Ready(read) = self.poll_udp(cx, bufs, meta) {
			return Poll::Ready(read);
		}
		self.poll_relay(cx, bufs, meta).map(Ok)
	}

	fn local_addr(&self) -> io::Result<SocketAddr> {
		self.udp.io.local_addr()
	}

	fn max_receive_segments(&self) -> NonZeroUsize {
		self.udp.state.gro_segments()
	}

	fn may_fragment(&self) -> bool {
		self.udp.state.may_fragment()
	}
}

/// One task's sender on a [`Mux`].
struct MuxSender {
	/// The UDP socket.
	udp:        Udp,
	/// The relay link.
	relay:      Option<RelayLink>,
	/// Where it may send direct datagrams (an endpoint that serves).
	permits:    Option<Arc<Permits>>,
	/// Waits for the UDP socket to take more, after a full buffer.
	writable:   Option<Pin<Box<dyn Future<Output = io::Result<()>> + Send + Sync>>>,
	/// When a failed send was last logged.
	last_error: Option<Instant>,
}

impl fmt::Debug for MuxSender {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str("MuxSender")
	}
}

impl UdpSender for MuxSender {
	fn poll_send(
		self: Pin<&mut Self>,
		transmit: &Transmit<'_>,
		cx: &mut Context<'_>,
	) -> Poll<io::Result<()>> {
		let this = self.get_mut();
		if let Some(relay) = &this.relay
			&& is_relayed(transmit.destination)
		{
			relay.send(transmit.destination, transmit.contents, transmit.segment_size);
			return Poll::Ready(Ok(()));
		}
		if let Some(permits) = &this.permits
			&& !permits.allows(transmit.destination, Instant::now())
		{
			// Dropped as a lost datagram: no permit (a probe an
			// unauthorised peer asked for).
			return Poll::Ready(Ok(()));
		}
		loop {
			if let Some(writable) = &mut this.writable {
				let ready = ready!(writable.as_mut().poll(cx));
				this.writable = None;
				ready?;
			}
			let Udp { io, state } = &this.udp;
			match io.try_io(Interest::WRITABLE, || state.try_send((&**io).into(), transmit)) {
				Ok(()) => return Poll::Ready(Ok(())),
				Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
					let io = Arc::clone(io);
					this.writable = Some(Box::pin(async move { io.writable().await }));
				},
				Err(error) => {
					let now = Instant::now();
					if this
						.last_error
						.is_none_or(|last| now.duration_since(last) > LOG_EVERY)
					{
						this.last_error = Some(now);
						tracing::warn!(
							%error,
							destination = %transmit.destination,
							len = transmit.contents.len(),
							"the node's UDP send failed"
						);
					}
					return Poll::Ready(Ok(()));
				},
			}
		}
	}

	fn max_transmit_segments(&self) -> NonZeroUsize {
		self.udp.state.max_gso_segments()
	}
}
