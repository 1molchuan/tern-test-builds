//! Faults on the wire: injected by a UDP forwarder on loopback ([`Shim`]).
//!
//! Placed between
//! a dialer and a node, losing, delaying or swallowing their datagrams as a
//! test tells it ([`Fault`]). Races, stalls and resumes play out over real
//! QUIC without root or network namespaces.
//!
//! # Example
//! ```ignore
//! let shim = Shim::start(node_addr).await?;
//! let way = Way::from(shim.addr());
//! shim.set(Fault::Blackhole); // the path dies
//! shim.set(Fault::Pass); // and comes back
//! ```

use std::{
	collections::{HashMap, hash_map::Entry},
	io,
	net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
	sync::Arc,
	time::Duration,
};

use parking_lot::Mutex;
use tokio::{
	net::UdpSocket,
	task::{JoinHandle, JoinSet},
};

/// What a [`Shim`] does to every datagram, either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fault {
	/// Forwards it.
	#[default]
	Pass,
	/// Drops it: a path that died.
	Blackhole,
	/// Drops it with this chance, in percent (100 or more: every one).
	Drop(u8),
	/// Forwards it this much later.
	Delay(Duration),
}

impl Fault {
	/// How long the next datagram waits before it goes on; `None` when it
	/// is dropped.
	fn delay(self) -> Option<Duration> {
		match self {
			Self::Pass => Some(Duration::ZERO),
			Self::Blackhole => None,
			Self::Drop(percent) => (roll() >= u32::from(percent)).then_some(Duration::ZERO),
			Self::Delay(delay) => Some(delay),
		}
	}
}

/// A number from 0 to 99, at random.
fn roll() -> u32 {
	let mut bytes = [0u8; 4];
	let _ = getrandom::fill(&mut bytes);
	u32::from_le_bytes(bytes) % 100
}

/// A UDP forwarder on loopback in front of a target.
///
/// For tests that need a
/// path to fail, lose or lag on command: dial [`Shim::addr`] instead of the
/// target, and [`Shim::set`] says what happens to the datagrams, either
/// way, from then on. Each address that sends to the shim gets a socket of
/// its own toward the target, so the target tells senders apart (and sees a
/// sender that moved to a fresh socket migrate). Stops when dropped, but
/// for datagrams it is still delaying.
pub struct Shim {
	/// Where senders send.
	addr:  SocketAddr,
	/// What happens to datagrams.
	fault: Arc<Mutex<Fault>>,
	/// The forwarder.
	task:  JoinHandle<()>,
}

impl Shim {
	/// A shim in front of `target` on the loopback address of its family,
	/// passing everything, running on the current tokio runtime.
	///
	/// # Errors
	/// When its socket cannot be bound.
	pub async fn start(target: SocketAddr) -> io::Result<Self> {
		let front = Arc::new(UdpSocket::bind(loopback(target)).await?);
		let addr = front.local_addr()?;
		let fault = Arc::new(Mutex::new(Fault::Pass));
		let task = tokio::spawn(forward(front, target, Arc::clone(&fault)));
		Ok(Self { addr, fault, task })
	}

	/// The address to dial in place of the target.
	pub const fn addr(&self) -> SocketAddr {
		self.addr
	}

	/// Does `fault` to every datagram from now on.
	pub fn set(&self, fault: Fault) {
		*self.fault.lock() = fault;
	}
}

impl Drop for Shim {
	fn drop(&mut self) {
		self.task.abort();
	}
}

/// Port 0 on the loopback address of `target`'s family.
const fn loopback(target: SocketAddr) -> SocketAddr {
	let ip = match target {
		SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::LOCALHOST),
		SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::LOCALHOST),
	};
	SocketAddr::new(ip, 0)
}

/// Whether a receive failed for an ICMP error an earlier send drew (some
/// systems report one on the next receive), which ends nothing.
fn transient(error: &io::Error) -> bool {
	matches!(error.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionRefused)
}

/// Forwards what senders send to `front` on to `target`, each from a socket
/// of its own, and the target's answers back to them, as `fault` says.
async fn forward(front: Arc<UdpSocket>, target: SocketAddr, fault: Arc<Mutex<Fault>>) {
	let mut toward: HashMap<SocketAddr, Arc<UdpSocket>> = HashMap::new();
	// The answers' carriers, stopped with this task.
	let mut back = JoinSet::new();
	let mut buf = vec![0u8; usize::from(u16::MAX)];
	loop {
		let (len, from) = match front.recv_from(&mut buf).await {
			Ok(received) => received,
			Err(error) if transient(&error) => continue,
			Err(_) => return,
		};
		let upstream = match toward.entry(from) {
			Entry::Occupied(entry) => Arc::clone(entry.get()),
			Entry::Vacant(entry) => {
				let Ok(socket) = UdpSocket::bind(loopback(target)).await else {
					continue;
				};
				let socket = Arc::clone(entry.insert(Arc::new(socket)));
				let carry = answer(Arc::clone(&socket), Arc::clone(&front), from, Arc::clone(&fault));
				back.spawn(carry);
				socket
			},
		};
		let now = *fault.lock();
		pass(&upstream, target, &buf[..len], now).await;
	}
}

/// Carries what the target sends to `upstream` back through `front` to
/// `sender`, as `fault` says.
async fn answer(
	upstream: Arc<UdpSocket>,
	front: Arc<UdpSocket>,
	sender: SocketAddr,
	fault: Arc<Mutex<Fault>>,
) {
	let mut buf = vec![0u8; usize::from(u16::MAX)];
	loop {
		let len = match upstream.recv_from(&mut buf).await {
			Ok((len, _)) => len,
			Err(error) if transient(&error) => continue,
			Err(_) => return,
		};
		let now = *fault.lock();
		pass(&front, sender, &buf[..len], now).await;
	}
}

/// Sends `datagram` from `socket` to `to` as `fault` says: at once, later
/// (from a task of its own, so later datagrams are not held up), or not at
/// all.
async fn pass(socket: &Arc<UdpSocket>, to: SocketAddr, datagram: &[u8], fault: Fault) {
	match fault.delay() {
		None => {},
		Some(delay) if delay.is_zero() => {
			let _ = socket.send_to(datagram, to).await;
		},
		Some(delay) => {
			let (socket, datagram) = (Arc::clone(socket), datagram.to_vec());
			tokio::spawn(async move {
				tokio::time::sleep(delay).await;
				let _ = socket.send_to(&datagram, to).await;
			});
		},
	}
}

#[cfg(test)]
mod tests {
	use tokio::time::Instant;

	use super::*;

	/// An echo server on loopback.
	async fn echo() -> SocketAddr {
		let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
			.await
			.expect("bind");
		let addr = socket.local_addr().expect("address");
		tokio::spawn(async move {
			let mut buf = [0u8; 64];
			while let Ok((len, from)) = socket.recv_from(&mut buf).await {
				let _ = socket.send_to(&buf[..len], from).await;
			}
		});
		addr
	}

	/// How long `client`'s datagram took to come back through `shim`, if it
	/// did within `wait`.
	async fn round_trip(client: &UdpSocket, shim: &Shim, wait: Duration) -> Option<Duration> {
		let sent = Instant::now();
		client.send_to(b"ping", shim.addr()).await.expect("send");
		let mut buf = [0u8; 64];
		let heard = tokio::time::timeout(wait, client.recv_from(&mut buf)).await;
		heard.ok().and_then(Result::ok).map(|_| sent.elapsed())
	}

	/// A shim forwards both ways, swallows everything in a blackhole, loses
	/// what its odds say and holds each datagram back for its delay, either
	/// way, as it is told at the time.
	#[tokio::test]
	async fn a_shim_passes_swallows_loses_and_delays_as_told() {
		let shim = Shim::start(echo().await).await.expect("shim");
		let client = UdpSocket::bind(loopback(shim.addr()))
			.await
			.expect("client");
		let (wait, gone) = (Duration::from_secs(2), Duration::from_millis(100));
		assert!(round_trip(&client, &shim, wait).await.is_some(), "passes");
		shim.set(Fault::Blackhole);
		assert_eq!(round_trip(&client, &shim, gone).await, None, "swallows");
		shim.set(Fault::Drop(100));
		assert_eq!(round_trip(&client, &shim, gone).await, None, "loses every one");
		shim.set(Fault::Drop(0));
		assert!(round_trip(&client, &shim, wait).await.is_some(), "loses none");
		let delay = Duration::from_millis(50);
		shim.set(Fault::Delay(delay));
		let took = round_trip(&client, &shim, wait)
			.await
			.expect("delayed, not lost");
		println!("MEASURE shim.delayed_round_trip_ms={:.1}", took.as_secs_f64() * 1e3);
		assert!(took >= delay * 2, "held back each way: {took:?}");
	}
}
