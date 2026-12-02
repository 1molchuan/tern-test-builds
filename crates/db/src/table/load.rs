//! Large data files opened in two steps: the leading rows at once, the
//! whole file on a thread of its own, so a block shows the columns and the
//! first rows while the rest is read.
//!
//! A format that can open on part of a file gives
//! [`crate::format::TableFormat`] an [`OpenHead`].
//! [`crate::sqlite::conn::Conn::open`] makes the [`Head`] its table and
//! hands the rest to a [`Loading`], whose wake asks the connection's owner
//! to put the whole file in place
//! ([`crate::sqlite::conn::Conn::finish_loading`]).

use std::{
	path::Path,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use stencil_thread::{Builder, Qos, Wake};

use super::{Error, Table};

/// Reads the whole file; stops with [`Error::Interrupted`] once the flag is
/// set.
pub type Rest = Box<dyn FnOnce(&AtomicBool) -> Result<Arc<dyn Table>, Error> + Send>;

/// A file opened on its leading rows.
pub struct Head {
	/// The rows read so far, as a table: the whole file when `rest` is
	/// `None`.
	pub table: Arc<dyn Table>,
	/// What reads the whole file, when `table` holds only its start.
	pub rest:  Option<Rest>,
}

/// Opens the file at `path` on about its first `bytes` (whole when it is
/// no longer).
pub type OpenHead = fn(&Path, u64) -> Result<Head, Error>;

/// A file being read whole on its own thread; dropping it stops the read.
pub struct Loading {
	done: flume::Receiver<Result<Arc<dyn Table>, Error>>,
	stop: Arc<AtomicBool>,
}

impl Loading {
	/// Starts `rest`; `wake` fires once it ended, read or not.
	pub fn spawn(rest: Rest, wake: Wake) -> Self {
		let (tx, done) = flume::bounded(1);
		let stop = Arc::new(AtomicBool::new(false));
		let flag = Arc::clone(&stop);
		// A dedicated thread: it blocks on the file. The user waits on the
		// row count and on queries that need every row.
		let spawned = Builder::new("table-load", Qos::User).spawn(move || {
			let _span = tracing::debug_span!("table_load").entered();
			let result = rest(&flag);
			if let Err(error) = &result
				&& !matches!(error, Error::Interrupted)
			{
				tracing::warn!(%error, "data file didn't read whole");
			}
			let _ = tx.send(result);
			wake.wake();
		});
		if let Err(error) = spawned {
			tracing::warn!(%error, "can't start reading the data file whole");
		}
		Self { done, stop }
	}

	/// The whole file once its read ended (the table, or why it failed);
	/// `None` while it goes on.
	pub fn take(&self) -> Option<Result<Arc<dyn Table>, Error>> {
		match self.done.try_recv() {
			Ok(result) => Some(result),
			Err(flume::TryRecvError::Empty) => None,
			// The thread never started.
			Err(flume::TryRecvError::Disconnected) => Some(Err(Error::Interrupted)),
		}
	}
}

impl Drop for Loading {
	fn drop(&mut self) {
		self.stop.store(true, Ordering::Relaxed);
	}
}
