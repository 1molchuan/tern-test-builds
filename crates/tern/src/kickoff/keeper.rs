//! Heartbeats the machines the window is connected to and lists them.
//!
//! The [`Keeper`] thread ticks every minute (or at once when asked):
//! it lists the account's machines for the window, heartbeats every
//! machine the window is connected to (cloud.stencil.so releases a machine
//! nobody heartbeated for ten minutes) and releases the ones the window
//! let go. A failed request is logged and tried again next tick.

use std::{io, time::Duration};

use kanal::{ReceiveErrorTimeout, Receiver, Sender};
use stencil_window::Wake;

use super::cloud::{Client, Machine};
use crate::account::Access;

/// How often the keeper lists and heartbeats on its own.
const TICK: Duration = Duration::from_secs(60);

/// Work for the keeper.
enum Job {
	/// The machines to heartbeat from now on.
	Connected(Vec<String>),
	/// Release a machine, then list.
	Release(String),
	/// List now.
	Refresh,
}

/// The keeper: a thread that keeps the connected machines alive and the
/// window's machine list fresh.
#[derive(Debug)]
pub struct Keeper {
	/// Work to do.
	jobs:  Sender<Job>,
	/// The lists it reports.
	lists: Receiver<Vec<Machine>>,
}

impl Keeper {
	/// Starts the keeper: `access` gets the account's tokens, `wake` wakes
	/// the window when a new list is in.
	///
	/// # Errors
	/// The thread could not start.
	pub fn start(access: Access, wake: Wake) -> io::Result<Self> {
		let (jobs, rx) = kanal::unbounded();
		let (tx, lists) = kanal::unbounded();
		std::thread::Builder::new()
			.name(String::from("tern-cloud-keeper"))
			.spawn(move || run(&Client::new(access), &rx, &tx, &wake))?;
		Ok(Self { jobs, lists })
	}

	/// The machines to heartbeat every tick: those the window is connected
	/// to.
	pub fn set_connected(&self, ids: Vec<String>) {
		let _ = self.jobs.send(Job::Connected(ids));
	}

	/// Releases machine `id`, then lists at once.
	pub fn release(&self, id: &str) {
		let _ = self.jobs.send(Job::Release(id.to_owned()));
	}

	/// Lists now, whatever the schedule.
	pub fn refresh(&self) {
		let _ = self.jobs.send(Job::Refresh);
	}

	/// The newest list reported since the last poll.
	pub fn poll(&self) -> Option<Vec<Machine>> {
		let mut latest = None;
		while let Ok(Some(list)) = self.lists.try_recv() {
			latest = Some(list);
		}
		latest
	}
}

/// The keeper thread; ends when the [`Keeper`] goes.
fn run(cloud: &Client, jobs: &Receiver<Job>, lists: &Sender<Vec<Machine>>, wake: &Wake) {
	let mut connected: Vec<String> = Vec::new();
	let list = || match cloud.list() {
		Ok(machines) => {
			if lists.send(machines).is_ok() {
				wake();
			}
		},
		Err(e) => tracing::debug!(error = %e, "cloud list failed"),
	};
	loop {
		list();
		for id in &connected {
			if let Err(e) = cloud.heartbeat(id) {
				tracing::debug!(machine = %id, error = %e, "cloud heartbeat failed");
			}
		}
		match jobs.recv_timeout(TICK) {
			Ok(Job::Connected(ids)) => connected = ids,
			Ok(Job::Release(id)) => {
				if let Err(e) = cloud.release(&id) {
					tracing::debug!(machine = %id, error = %e, "cloud release failed");
				}
			},
			Ok(Job::Refresh) | Err(ReceiveErrorTimeout::Timeout) => {},
			Err(ReceiveErrorTimeout::Closed | ReceiveErrorTimeout::SendClosed) => return,
		}
	}
}
