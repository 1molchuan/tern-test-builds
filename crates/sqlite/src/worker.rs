//! A [`Conn`] on its own thread, so the UI never waits for SQLite.
//!
//! The UI hands the worker [`Op`]s ([`Engine::submit`]) whose events it
//! drains ([`Engine::drain`]), or closures over the connection
//! ([`Db::call`]) whose results come through a [`Pending`]. Either kind
//! runs one at a time, in order, on an [`engine::Session`], and the UI
//! checks once the window's [`Wake`] fires (the worker wakes it after
//! every job). A long statement stops at [`Engine::interrupt`]
//! (`sqlite3_interrupt`); closures that report progress capture their own
//! channel and call [`Db::wake`]'s handle.
//!
//! ```ignore
//! let db = Db::spawn(wake);
//! let mut opened = db.call(|c| c.open(Target::file(path), &options));
//! // later, on the UI thread after a wake:
//! if let Some(result) = opened.take() { … }
//! ```

use std::{
	collections::HashSet,
	sync::{
		Arc,
		atomic::{AtomicU64, AtomicUsize, Ordering},
	},
	thread,
};

use parking_lot::Mutex;

use crate::{
	conn::{Conn, Log},
	engine::{self, Generations},
	ops::{Engine, Event, Op, PageCaps, Ticket},
};

/// Wakes the UI thread after a job finished.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// A job for the worker.
enum Job {
	/// A closure over the connection.
	Call(Box<dyn FnOnce(&mut Conn) + Send>),
	/// An op and its ticket.
	Op(Ticket, Op),
}

/// What the UI and the worker share.
struct Shared {
	/// Interrupts the open connection's running statement.
	interrupt: Mutex<Option<rusqlite::InterruptHandle>>,
	/// Jobs queued or running.
	queued:    AtomicUsize,
	/// Ops' events not drained yet.
	events:    Mutex<Vec<(Ticket, Event)>>,
	/// Tickets given up on before they ran.
	canceled:  Mutex<HashSet<Ticket>>,
}

/// The UI's handle on a connection running on its own thread. Dropping it
/// interrupts what runs and lets the thread finish on its own.
pub struct Db {
	/// Where jobs go.
	jobs:        crossbeam_channel::Sender<Job>,
	/// The interrupt handle and the queue depth.
	shared:      Arc<Shared>,
	/// The connection's statement log.
	log:         Log,
	/// The UI's wake.
	wake:        Wake,
	/// The last ticket given.
	ticket:      AtomicU64,
	/// Each model's current generation.
	generations: Generations,
}

impl Db {
	/// Starts a worker with no database open (send [`Op::Open`]).
	pub fn spawn(wake: Wake) -> Self {
		let (jobs, inbox) = crossbeam_channel::unbounded::<Job>();
		let shared = Arc::new(Shared {
			interrupt: Mutex::new(None),
			queued:    AtomicUsize::new(0),
			events:    Mutex::new(Vec::new()),
			canceled:  Mutex::new(HashSet::new()),
		});
		let generations = Generations::default();
		let session = engine::Session::new(Arc::clone(&generations), PageCaps::default());
		let log = session.conn().log().clone();
		let worker = Arc::clone(&shared);
		let waker = Arc::clone(&wake);
		thread::Builder::new()
			.name(String::from("sqlite"))
			.spawn(move || {
				tracing::debug!("sqlite worker started");
				let mut session = session;
				for job in inbox {
					{
						let _span = tracing::debug_span!("sqlite_job").entered();
						match job {
							Job::Call(job) => job(session.conn_mut()),
							Job::Op(ticket, _) if worker.canceled.lock().remove(&ticket) => {},
							Job::Op(ticket, op) => {
								let reply = session.apply(ticket, op, &mut |event| {
									worker.events.lock().push((ticket, event));
									waker();
								});
								worker.events.lock().push((ticket, Event::Done(reply)));
							},
						}
					}
					*worker.interrupt.lock() = session.conn().interrupt_handle();
					worker.queued.fetch_sub(1, Ordering::AcqRel);
					waker();
				}
				if let Err(error) = session.conn_mut().close() {
					tracing::warn!(error = %error, "cannot close the database as the worker ends");
				}
				tracing::debug!("sqlite worker done");
			})
			.expect("spawning the sqlite worker");
		Self { jobs, shared, log, wake, ticket: AtomicU64::new(0), generations }
	}

	/// Queues `job`, counting it.
	fn send(&self, job: Job) {
		self.shared.queued.fetch_add(1, Ordering::AcqRel);
		if self.jobs.send(job).is_err() {
			self.shared.queued.fetch_sub(1, Ordering::AcqRel);
		}
	}

	/// Runs `job` on the worker after the jobs before it; its result
	/// arrives in the returned [`Pending`].
	pub fn call<T: Send + 'static>(
		&self,
		job: impl FnOnce(&mut Conn) -> T + Send + 'static,
	) -> Pending<T> {
		let (tx, rx) = crossbeam_channel::bounded(1);
		self.send(Job::Call(Box::new(move |conn: &mut Conn| {
			// The UI may have dropped its `Pending`: nobody wants the result.
			let _ = tx.send(job(conn));
		})));
		Pending { rx: Some(rx) }
	}

	/// Whether jobs are queued or running.
	pub fn busy(&self) -> bool {
		self.shared.queued.load(Ordering::Acquire) > 0
	}

	/// The UI's wake, for jobs that report progress before they finish.
	pub fn wake(&self) -> Wake {
		Arc::clone(&self.wake)
	}
}

impl Engine for Db {
	fn submit(&self, op: Op) -> Ticket {
		let ticket = self.ticket.fetch_add(1, Ordering::Relaxed) + 1;
		self.send(Job::Op(ticket, op));
		ticket
	}

	fn drain(&self) -> Vec<(Ticket, Event)> {
		std::mem::take(&mut *self.shared.events.lock())
	}

	/// `sqlite3_interrupt`: the running statement fails with
	/// `SQLITE_INTERRUPT`.
	fn interrupt(&self) {
		if let Some(handle) = self.shared.interrupt.lock().as_ref() {
			handle.interrupt();
		}
	}

	fn cancel(&self, ticket: Ticket) {
		self.shared.canceled.lock().insert(ticket);
	}

	fn stale(&self, model: u32, generation: u64) {
		let mut generations = self.generations.lock();
		let current = generations.entry(model).or_default();
		*current = (*current).max(generation);
	}

	/// The connection's statement log (the SQL Log), readable while jobs run.
	fn log(&self) -> &Log {
		&self.log
	}

	fn chunk(&self, preferred: usize) -> usize {
		preferred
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
	use crate::{
		conn::{OpenOptions, Target},
		ident::Quotes,
		ops::{Engine as _, Event, Op, Reply},
	};

	#[test]
	fn jobs_run_in_order_and_report_through_pending() {
		let db = Db::spawn(Arc::new(|| {}));
		let first = db.call(|_| 1);
		let second = db.call(|_| 2);
		assert_eq!(second.wait(), Some(2));
		assert_eq!(first.wait(), Some(1));
	}

	#[test]
	fn ops_answer_under_their_tickets() {
		let db = Db::spawn(Arc::new(|| {}));
		// Holds the worker until the ops below are queued (and one canceled).
		let (go, wait) = crossbeam_channel::bounded::<()>(0);
		db.call(move |_| {
			wait.recv().ok();
		});
		let open = db.submit(Op::Open {
			target:  Target::Memory,
			options: OpenOptions::default(),
			quotes:  Quotes::Double,
			project: None,
		});
		let canceled = db.submit(Op::Value { sql: String::from("SELECT 1") });
		db.cancel(canceled);
		let value = db.submit(Op::Value { sql: String::from("SELECT 2") });
		go.send(()).unwrap();
		db.call(|_| ()).wait();
		let events = db.drain();
		assert_eq!(events.len(), 2, "the canceled op never ran");
		assert!(matches!(&events[0], (t, Event::Done(Reply::Opened(Ok(_)))) if *t == open));
		assert!(matches!(
			&events[1],
			(t, Event::Done(Reply::Value(Ok(crate::Value::Integer(2))))) if *t == value
		));
		assert!(db.drain().is_empty());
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
