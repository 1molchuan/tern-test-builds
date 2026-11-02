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
//!
//! A receive error returned to noq ends the endpoint for good, so a UDP
//! socket the system took away (iOS reclaims a suspended app's sockets:
//! receives then fail with `ENOTCONN`, sends with `EPIPE`) is replaced by
//! a fresh one on its address instead ([`Udp::replace`]); its connections
//! carry on from there as from a new path, and relayed ones never notice.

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
use parking_lot::{RwLock, RwLockReadGuard};
use tokio::io::Interest;

use super::{RelayLink, is_relayed, link::Relayed};
use crate::{direct::Permits, live};

/// How often a failing UDP send is logged at most.
const LOG_EVERY: Duration = Duration::from_secs(60);

/// The UDP socket a [`Mux`] and its senders share: the one in use, until
/// the system takes it away ([`Udp::replace`]).
#[derive(Clone)]
struct Udp(Arc<RwLock<Arc<Bound>>>);

/// A UDP socket, registered with Tokio.
struct Bound {
	/// The socket.
	io:    tokio::net::UdpSocket,
	/// noq's state for it (GSO, GRO, ECN, MTU options).
	state: UdpSocketState,
	/// Where it is bound: a fresh socket takes the address again.
	addr:  SocketAddr,
}

impl Bound {
	/// `socket` (bound, not yet registered with Tokio), registered.
	fn new(socket: std::net::UdpSocket) -> io::Result<Self> {
		let addr = socket.local_addr()?;
		let state = UdpSocketState::new((&socket).into())?;
		let io = tokio::net::UdpSocket::from_std(socket)?;
		Ok(Self { io, state, addr })
	}
}

impl Udp {
	/// The socket in use, held: [`Self::replace`] waits for it.
	fn current(&self) -> RwLockReadGuard<'_, Arc<Bound>> {
		self.0.read()
	}

	/// Replaces `taken`, the socket the system took away (`why`), with a
	/// fresh one on its address (a server's port stays the one its peers
	/// dial), or on another port of its IP while something still holds the
	/// taken one open; nothing when another caller replaced it already.
	///
	/// # Errors
	/// When no socket can be bound.
	fn replace(&self, taken: Arc<Bound>, why: &io::Error) -> io::Result<()> {
		let mut current = self.0.write();
		if !Arc::ptr_eq(&current, &taken) {
			return Ok(());
		}
		let addr = taken.addr;
		// The taken socket keeps its port until it closes: another port
		// stands in while it does.
		*current = Arc::new(Bound::new(live::bind_udp(SocketAddr::new(addr.ip(), 0))?)?);
		drop(taken);
		if let Ok(bound) = live::bind_udp(addr).and_then(Bound::new) {
			*current = Arc::new(bound);
		}
		tracing::info!(
			error = %why,
			from = %addr,
			to = %current.addr,
			"the system took the node's UDP socket; moved to a fresh one"
		);
		Ok(())
	}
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
		let udp = Udp(Arc::new(RwLock::new(Arc::new(Bound::new(socket)?))));
		let relay = relay.map(|link| {
			let stream = Box::pin(link.inbound().into_stream());
			(link, stream)
		});
		Ok(Self { udp, relay, relay_first: false, permits })
	}

	/// Fills `bufs` and `meta` from the UDP socket, or registers to be woken;
	/// a socket the system took away is replaced first ([`Udp::replace`]).
	fn poll_udp(
		&self,
		cx: &mut Context<'_>,
		bufs: &mut [IoSliceMut<'_>],
		meta: &mut [RecvMeta],
	) -> Poll<io::Result<usize>> {
		loop {
			let udp = self.udp.current();
			ready!(udp.io.poll_recv_ready(cx))?;
			let received = udp
				.io
				.try_io(Interest::READABLE, || udp.state.recv((&udp.io).into(), bufs, meta));
			match received {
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
				Err(error) if error.kind() == io::ErrorKind::NotConnected => {
					let taken = Arc::clone(&udp);
					drop(udp);
					self.udp.replace(taken, &error)?;
				},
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
			.field("udp", &self.udp.current().addr)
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
		Ok(self.udp.current().addr)
	}

	fn max_receive_segments(&self) -> NonZeroUsize {
		self.udp.current().state.gro_segments()
	}

	fn may_fragment(&self) -> bool {
		self.udp.current().state.may_fragment()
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
			let udp = this.udp.current();
			match udp
				.io
				.try_io(Interest::WRITABLE, || udp.state.try_send((&udp.io).into(), transmit))
			{
				Ok(()) => return Poll::Ready(Ok(())),
				Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
					let udp = Arc::clone(&udp);
					this.writable = Some(Box::pin(async move { udp.io.writable().await }));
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
		self.udp.current().state.max_gso_segments()
	}
}
