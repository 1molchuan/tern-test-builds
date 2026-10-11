//! A [`Conn`] on its own thread, so the UI never waits for SQLite.
//!
//! The UI hands the worker closures over the connection ([`Db::call`]);
//! they run one at a time, in order, and each returns its result through a
//! [`Pending`] the UI checks once the window's [`Wake`] fires (the worker
//! wakes it after every job). A long statement stops at
//! [`Db::interrupt`] (`sqlite3_interrupt`); closures that report progress
//! capture their own channel and call [`Db::wake`]'s handle.
//!
//! ```ignore
//! let db = Db::spawn(wake);
//! let mut opened = db.call(|c| c.open(Target::file(path), &options));
//! // later, on the UI thread after a wake:
//! if let Some(result) = opened.take() { … }
//! ```

use std::{
	sync::{
		Arc,
		atomic::{AtomicUsize, Ordering},
	},
	thread,
};

use parking_lot::Mutex;

use crate::conn::{Conn, Log};

/// Wakes the UI thread after a job finished.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// A job for the worker.
type Job = Box<dyn FnOnce(&mut Conn) + Send>;

/// What the UI and the worker share.
struct Shared {
	/// Interrupts the open connection's running statement.
	interrupt: Mutex<Option<rusqlite::InterruptHandle>>,
	/// Jobs queued or running.
	queued:    AtomicUsize,
}

/// The UI's handle on a connection running on its own thread. Dropping it
/// interrupts what runs and lets the thread finish on its own.
pub struct Db {
	/// Where jobs go.
	jobs:   crossbeam_channel::Sender<Job>,
	/// The interrupt handle and the queue depth.
	shared: Arc<Shared>,
	/// The connection's statement log.
	log:    Log,
	/// The UI's wake.
	wake:   Wake,
}

impl Db {
	/// Starts a worker with no database open; open one with
	/// [`Conn::open`] through [`Db::call`].
	pub fn spawn(wake: Wake) -> Self {
		let (jobs, inbox) = crossbeam_channel::unbounded::<Job>();
		let shared = Arc::new(Shared { interrupt: Mutex::new(None), queued: AtomicUsize::new(0) });
		let conn = Conn::new();
		let log = conn.log().clone();
		let worker = Arc::clone(&shared);
		let waker = Arc::clone(&wake);
		thread::Builder::new()
			.name(String::from("sqlite"))
			.spawn(move || {
				tracing::debug!("sqlite worker started");
				let mut conn = conn;
				for job in inbox {
					{
						let _span = tracing::debug_span!("sqlite_job").entered();
						job(&mut conn);
					}
					*worker.interrupt.lock() = conn.interrupt_handle();
					worker.queued.fetch_sub(1, Ordering::AcqRel);
					waker();
				}
				if let Err(error) = conn.close() {
					tracing::warn!(error = %error, "cannot close the database as the worker ends");
				}
				tracing::debug!("sqlite worker done");
			})
			.expect("spawning the sqlite worker");
		Self { jobs, shared, log, wake }
	}

	/// Runs `job` on the worker after the jobs before it; its result
	/// arrives in the returned [`Pending`].
	pub fn call<T: Send + 'static>(
		&self,
		job: impl FnOnce(&mut Conn) -> T + Send + 'static,
	) -> Pending<T> {
		let (tx, rx) = crossbeam_channel::bounded(1);
		self.shared.queued.fetch_add(1, Ordering::AcqRel);
		let sent = self.jobs.send(Box::new(move |conn: &mut Conn| {
			// The UI may have dropped its `Pending`: nobody wants the result.
			let _ = tx.send(job(conn));
		}));
		if sent.is_err() {
			self.shared.queued.fetch_sub(1, Ordering::AcqRel);
		}
		Pending { rx: Some(rx) }
	}

	/// Interrupts the statement running now (`sqlite3_interrupt`): it fails
	/// with `SQLITE_INTERRUPT`. Jobs queued after it still run.
	pub fn interrupt(&self) {
		if let Some(handle) = self.shared.interrupt.lock().as_ref() {
			handle.interrupt();
		}
	}

	/// Whether jobs are queued or running.
	pub fn busy(&self) -> bool {
		self.shared.queued.load(Ordering::Acquire) > 0
	}

	/// The connection's statement log (the SQL Log), readable while jobs run.
	pub const fn log(&self) -> &Log {
		&self.log
	}

	/// The UI's wake, for jobs that report progress before they finish.
	pub fn wake(&self) -> Wake {
		Arc::clone(&self.wake)
	}
}

impl Drop for Db {
	fn drop(&mut self) {
		self.interrupt();
	}
}

/// A job's result on its way from the worker.
pub struct Pending<T> {
	/// `None` once taken.
	rx: Option<crossbeam_channel::Receiver<T>>,
}

impl<T> Pending<T> {
	/// The result once the job finished (once; `None` before and after).
	pub fn take(&mut self) -> Option<T> {
		let value = self.rx.as_ref()?.try_recv().ok()?;
		self.rx = None;
		Some(value)
	}

	/// Whether the result is still to be taken.
	pub const fn waiting(&self) -> bool {
		self.rx.is_some()
	}

	/// Blocks until the job finished (tests, headless tools); `None` when
	/// the worker is gone or the result was taken.
	pub fn wait(mut self) -> Option<T> {
		self.rx.take()?.recv().ok()
	}
}

#[cfg(test)]
mod tests {
	use std::{
		sync::Arc,
		time::{Duration, Instant},
	};

	use super::Db;
	use crate::conn::{OpenOptions, Target};

	#[test]
	fn jobs_run_in_order_and_report_through_pending() {
		let db = Db::spawn(Arc::new(|| {}));
		let first = db.call(|_| 1);
		let second = db.call(|_| 2);
		assert_eq!(second.wait(), Some(2));
		assert_eq!(first.wait(), Some(1));
	}

	#[test]
	fn interrupt_stops_the_running_job() {
		let db = Db::spawn(Arc::new(|| {}));
		db.call(|c| c.open(Target::Memory, &OpenOptions::default()).map(drop))
			.wait()
			.unwrap()
			.unwrap();
		let mut running = db.call(|c| {
			c.count("WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM c) SELECT i FROM c")
		});
		assert!(db.busy());
		// An interrupt before the statement starts is lost: repeat until one
		// lands while it runs.
		let deadline = Instant::now() + Duration::from_secs(10);
		let stopped = loop {
			db.interrupt();
			if let Some(result) = running.take() {
				break result;
			}
			assert!(Instant::now() < deadline, "the job never stopped");
			std::thread::sleep(Duration::from_millis(10));
		};
		assert!(matches!(stopped, Err(crate::Error::Interrupted)));
		assert_eq!(
			db.call(|c| c.query_value("SELECT 1").unwrap()).wait(),
			Some(crate::Value::Integer(1))
		);
	}
}
