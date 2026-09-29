//! Rate-limits failed authentication per source network: after
//! [`MAX_FAILURES`] failures within [`WINDOW`], new connections from that
//! network are refused until the window passes. An IPv4 address is its own
//! network; IPv6 sources count per `/64` (one host can pick a fresh address
//! in its prefix for every attempt), IPv4-mapped IPv6 as IPv4. Above that,
//! [`GLOBAL_FAILURES`] failures within [`WINDOW`] from anywhere refuse every
//! new connection until the window passes: a botnet spread over many
//! networks is slowed as a whole, at the price of locking everyone out
//! while it lasts.

use std::{
	collections::HashMap,
	net::IpAddr,
	time::{Duration, Instant},
};

/// Failures a network may have within [`WINDOW`].
pub(super) const MAX_FAILURES: u32 = 5;
/// Failures everyone together may have within [`WINDOW`].
pub(super) const GLOBAL_FAILURES: u32 = 256;
/// How long failures count.
pub(super) const WINDOW: Duration = Duration::from_secs(60);
/// Networks tracked at most (the oldest are forgotten beyond it).
const MAX_TRACKED: usize = 4096;

/// The network failures from `ip` count against: the IPv4 address, or the
/// IPv6 `/64`.
fn network(ip: IpAddr) -> IpAddr {
	match ip.to_canonical() {
		IpAddr::V4(v4) => IpAddr::V4(v4),
		IpAddr::V6(v6) => IpAddr::V6((u128::from(v6) & !u128::from(u64::MAX)).into()),
	}
}

/// Failures by network, and in total.
#[derive(Debug, Default)]
pub(super) struct Limiter {
	/// Failure count and when the first counted one happened, by network.
	failures: HashMap<IpAddr, (u32, Instant)>,
	/// Every failure's count and since when.
	global:   Option<(u32, Instant)>,
}

impl Limiter {
	/// Whether a connection from `ip` is refused at `now`.
	pub(super) fn blocked(&mut self, ip: IpAddr, now: Instant) -> bool {
		match self.global {
			Some((_, since)) if now.duration_since(since) >= WINDOW => self.global = None,
			Some((count, _)) if count >= GLOBAL_FAILURES => return true,
			_ => {},
		}
		let net = network(ip);
		match self.failures.get(&net) {
			Some(&(_, since)) if now.duration_since(since) >= WINDOW => {
				self.failures.remove(&net);
				false
			},
			Some(&(count, _)) => count >= MAX_FAILURES,
			None => false,
		}
	}

	/// Counts a failure from `ip` at `now`.
	pub(super) fn fail(&mut self, ip: IpAddr, now: Instant) {
		let global = self.global.get_or_insert((0, now));
		if now.duration_since(global.1) >= WINDOW {
			*global = (0, now);
		}
		global.0 = global.0.saturating_add(1);
		let net = network(ip);
		if self.failures.len() >= MAX_TRACKED && !self.failures.contains_key(&net) {
			self
				.failures
				.retain(|_, &mut (_, since)| now.duration_since(since) < WINDOW);
			if self.failures.len() >= MAX_TRACKED
				&& let Some(oldest) = self
					.failures
					.iter()
					.min_by_key(|(_, (_, since))| *since)
					.map(|(ip, _)| *ip)
			{
				self.failures.remove(&oldest);
			}
		}
		let entry = self.failures.entry(net).or_insert((0, now));
		if now.duration_since(entry.1) >= WINDOW {
			*entry = (0, now);
		}
		entry.0 = entry.0.saturating_add(1);
	}

	/// Forgets `ip`'s network's failures (it authenticated).
	pub(super) fn succeed(&mut self, ip: IpAddr) {
		self.failures.remove(&network(ip));
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn repeated_failures_block_an_address_for_the_window() {
		let mut limiter = Limiter::default();
		let (bad, good) = (IpAddr::from([10, 0, 0, 1]), IpAddr::from([10, 0, 0, 2]));
		let t0 = Instant::now();
		for _ in 0..MAX_FAILURES - 1 {
			limiter.fail(bad, t0);
		}
		assert!(!limiter.blocked(bad, t0), "one failure short");
		limiter.fail(bad, t0);
		assert!(limiter.blocked(bad, t0 + Duration::from_secs(1)));
		assert!(!limiter.blocked(good, t0), "others are unaffected");
		assert!(!limiter.blocked(bad, t0 + WINDOW), "the window passes");
		limiter.fail(bad, t0 + WINDOW);
		assert!(!limiter.blocked(bad, t0 + WINDOW), "counting starts over");
		limiter.succeed(bad);
		assert!(limiter.failures.is_empty());
	}

	#[test]
	fn ipv6_addresses_in_one_prefix_share_a_limit() {
		let mut limiter = Limiter::default();
		let t0 = Instant::now();
		for i in 0..MAX_FAILURES {
			limiter.fail(format!("2001:db8:1:2::{:x}", i + 1).parse().expect("ip"), t0);
		}
		let fresh: IpAddr = "2001:db8:1:2:ffff:1:2:3".parse().expect("ip");
		assert!(limiter.blocked(fresh, t0), "a new address in the same /64");
		assert!(
			!limiter.blocked("2001:db8:1:3::1".parse().expect("ip"), t0),
			"the next /64 is another network"
		);
		// IPv4-mapped sources count as the IPv4 address.
		for _ in 0..MAX_FAILURES {
			limiter.fail("::ffff:192.0.2.7".parse().expect("ip"), t0);
		}
		assert!(limiter.blocked(IpAddr::from([192, 0, 2, 7]), t0));
		assert!(!limiter.blocked(IpAddr::from([192, 0, 2, 8]), t0), "IPv4 counts per address");
	}

	#[test]
	fn failures_from_everywhere_exhaust_a_global_budget() {
		let mut limiter = Limiter::default();
		let t0 = Instant::now();
		for i in 0..GLOBAL_FAILURES {
			let [a, b] = u16::try_from(i).expect("small").to_be_bytes();
			limiter.fail(IpAddr::from([198, 51, a, b]), t0);
		}
		let stranger = IpAddr::from([203, 0, 113, 1]);
		assert!(limiter.blocked(stranger, t0), "the budget is spent for everyone");
		assert!(!limiter.blocked(stranger, t0 + WINDOW), "until the window passes");
	}
}
