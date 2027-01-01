//! One process sampler per process, shared by every consumer of this
//! machine's process table: a daemon's process sessions, its browser views of
//! task-manager blocks, a window's blocks. Each consumer holds a [`Lease`]
//! saying whether it wants samples now and how often; the sampler runs while
//! any lease wants them, at the shortest interval asked, pauses while none
//! does, and stops with the last lease. Every lease's wake hears every
//! sample; each consumer reads the latest and keeps its own place.

use std::{
	collections::HashMap,
	io,
	sync::{Arc, LazyLock, Weak},
	time::{Duration, SystemTime, UNIX_EPOCH},
};

use parking_lot::Mutex;
use stencil_thread::Wake;

use crate::{History, HistorySeries, Monitor, ProcAnomaly, Snapshot};

/// The shared sampler and its leases.
#[derive(Clone, Default)]
pub struct Hub(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
	/// The sampler, from the first lease that wanted samples.
	monitor:         Option<Monitor>,
	/// What each lease wants.
	leases:          HashMap<u64, Want>,
	/// The last lease's number.
	next:            u64,
	/// What the sampler was last told: sampling, every so often.
	told:            Option<(bool, Duration)>,
	/// Persistent multi-tier history across lease close/reopen.
	history:         History,
	/// Sequence number of the last snapshot recorded from the active monitor.
	last_recorded:   Option<u64>,
	/// Monotonic counter used for synthetic timestamps across monitor restarts.
	synthetic_ticks: u64,
}

/// A lease's wish.
struct Want {
	/// It wants samples now (its view is in sight).
	on:    bool,
	/// How often.
	every: Duration,
	/// Hears each sample.
	wake:  Wake,
}

/// A consumer's hold on the shared sampler; dropping it lets the sampler
/// slow down, pause or stop.
pub struct Lease {
	hub: Hub,
	id:  u64,
}

static SHARED: LazyLock<Hub> = LazyLock::new(Hub::default);

impl Hub {
	/// This process's sampler of this machine.
	pub fn shared() -> &'static Self {
		&SHARED
	}

	/// A new lease whose `wake` hears every sample; it wants none until it
	/// [`runs`](Lease::run).
	pub fn lease(&self, wake: Wake) -> Lease {
		let mut s = self.0.lock();
		s.next += 1;
		let id = s.next;
		s.leases
			.insert(id, Want { on: false, every: Duration::from_secs(2), wake });
		Lease { hub: self.clone(), id }
	}

	/// How many leases are held.
	pub fn leases(&self) -> usize {
		self.0.lock().leases.len()
	}

	/// Whether the sampler thread is running, and if so whether it samples
	/// and how often.
	pub fn state(&self) -> Option<(bool, Duration)> {
		let s = self.0.lock();
		s.monitor.as_ref().and(s.told)
	}

	/// Time-series history recorded by this hub over the last `window_secs`
	/// seconds. Persists across lease close and reopen for the process's
	/// lifetime.
	pub fn history_series(&self, window_secs: u64) -> HistorySeries {
		self.0.lock().history.series(window_secs)
	}

	/// Live processes currently flagged for sustained memory growth.
	pub fn anomalies(&self) -> Vec<ProcAnomaly> {
		self.0.lock().history.anomalies()
	}
}

impl Lease {
	/// Wants samples every `every` while `on`, else none: the sampler starts
	/// with the first lease that wants them and samples at the shortest
	/// interval wanted.
	///
	/// # Errors
	///
	/// The sampler thread could not start.
	pub fn run(&self, on: bool, every: Duration) -> io::Result<()> {
		let mut s = self.hub.0.lock();
		if let Some(want) = s.leases.get_mut(&self.id) {
			want.on = on;
			want.every = every;
		}
		steer(&self.hub, &mut s)
	}

	/// The newest sample, `None` before the first.
	pub fn latest(&self) -> Option<Arc<Snapshot>> {
		self.hub.0.lock().monitor.as_ref()?.latest()
	}

	/// Samples at once, also while paused (after a process was signaled).
	pub fn refresh(&self) {
		if let Some(monitor) = &self.hub.0.lock().monitor {
			monitor.refresh();
		}
	}

	/// Time-series history recorded by the underlying [`Hub`] over the last
	/// `window_secs` seconds.
	pub fn history_series(&self, window_secs: u64) -> HistorySeries {
		self.hub.history_series(window_secs)
	}

	/// Live processes flagged for sustained memory growth by the underlying
	/// [`Hub`].
	pub fn anomalies(&self) -> Vec<ProcAnomaly> {
		self.hub.anomalies()
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		let retired = {
			let mut s = self.hub.0.lock();
			s.leases.remove(&self.id);
			if s.leases.is_empty() {
				s.told = None;
				s.last_recorded = None;
				s.monitor.take()
			} else {
				if let Err(error) = steer(&self.hub, &mut s) {
					tracing::warn!(%error, "process sampler");
				}
				None
			}
		};
		// Outside the lock: a sample in flight may be waking the leases.
		if let Some(monitor) = retired {
			monitor.cancel();
		}
	}
}

/// Tells the sampler what its leases want together.
fn steer(hub: &Hub, s: &mut State) -> io::Result<()> {
	let every = s.leases.values().filter(|w| w.on).map(|w| w.every).min();
	match (&s.monitor, every) {
		(None, None) => {},
		(None, Some(every)) => {
			let weak = Arc::downgrade(&hub.0);
			s.last_recorded = None;
			s.monitor = Some(Monitor::start(every, Wake::new(move || fan_out(&weak)))?);
			s.told = Some((true, every));
		},
		(Some(monitor), every) => {
			let told = match every {
				Some(every) => (true, every),
				None => (false, s.told.map_or(Duration::from_secs(2), |(_, every)| every)),
			};
			if s.told != Some(told) {
				monitor.set_interval(told.1);
				monitor.set_paused(!told.0);
				s.told = Some(told);
			}
		},
	}
	Ok(())
}

/// A sample landed: record it into the hub's persistent history, then wake
/// every lease outside the lock.
fn fan_out(hub: &Weak<Mutex<State>>) {
	let Some(hub) = hub.upgrade() else {
		return;
	};
	let wakes: Vec<Wake> = {
		let mut s = hub.lock();
		if let Some(snap) = s.monitor.as_ref().and_then(Monitor::latest)
			&& s.last_recorded != Some(snap.seq)
		{
			s.last_recorded = Some(snap.seq);
			let ts = if crate::synthetic() {
				s.synthetic_ticks += 1;
				crate::synthetic::NOW + s.synthetic_ticks
			} else {
				SystemTime::now()
					.duration_since(UNIX_EPOCH)
					.map_or(0, |d| d.as_secs())
			};
			s.history.record(ts, &snap);
		}
		s.leases.values().map(|w| w.wake.clone()).collect()
	};
	for wake in wakes {
		wake.wake();
	}
}

#[cfg(test)]
mod tests {
	use std::time::Duration;

	use stencil_thread::Wake;

	use super::Hub;

	#[test]
	fn one_sampler_follows_the_fastest_lease_in_sight_and_stops_with_the_last() {
		crate::force_synthetic();
		let hub = Hub::default();
		let a = hub.lease(Wake::Noop);
		let b = hub.lease(Wake::Noop);
		assert_eq!(hub.state(), None, "no lease wants samples yet: no thread");
		a.run(true, Duration::from_secs(2)).unwrap();
		b.run(true, Duration::from_millis(500)).unwrap();
		assert_eq!(hub.state(), Some((true, Duration::from_millis(500))), "the shortest interval");
		b.run(false, Duration::from_millis(500)).unwrap();
		assert_eq!(
			hub.state(),
			Some((true, Duration::from_secs(2))),
			"a view out of sight counts out"
		);
		a.run(false, Duration::from_secs(2)).unwrap();
		assert_eq!(hub.state(), Some((false, Duration::from_secs(2))), "paused, not stopped");
		drop(a);
		assert_eq!(hub.leases(), 1);
		assert!(hub.state().is_some(), "a held lease keeps the thread");
		drop(b);
		assert_eq!(hub.state(), None, "the last lease stops it");
	}

	#[test]
	fn history_persists_across_lease_close_and_reopen() {
		crate::force_synthetic();
		let hub = Hub::default();
		let (tx, rx) = flume::unbounded();
		let lease = hub.lease(Wake::Channel(tx));
		lease.run(true, Duration::from_secs(1)).unwrap();
		rx.recv_timeout(Duration::from_secs(2))
			.expect("first synthetic sample");
		for _ in 0..5 {
			lease.refresh();
			rx.recv_timeout(Duration::from_secs(2))
				.expect("refreshed synthetic sample");
		}
		assert_eq!(hub.history_series(300).points.len(), 6);
		let anomalies = hub.anomalies();
		assert!(anomalies.iter().any(|a| a.pid == 1290 && a.mem_rising));

		// Close all leases; monitor stops, history remains intact.
		drop(lease);
		assert_eq!(hub.state(), None);
		assert_eq!(hub.history_series(300).points.len(), 6);

		// Reopen a new lease; new samples append cleanly on top of retained
		// history.
		let (tx2, rx2) = flume::unbounded();
		let lease2 = hub.lease(Wake::Channel(tx2));
		lease2.run(true, Duration::from_secs(1)).unwrap();
		rx2.recv_timeout(Duration::from_secs(2))
			.expect("sample after reopen");
		assert_eq!(hub.history_series(300).points.len(), 7);
	}
}
