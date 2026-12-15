//! File watches for the repositories git views show on this machine: a
//! change in one refreshes it, so a watched repository is not polled.
//!
//! The Files engine already watches the repository it lends its status runs
//! to ([`crate::filetree::lend`]); every other repository a git view shows on
//! this machine gets a [`RepoWatch`] of its own here while it shows: one OS
//! watch of the tree on macOS and Windows, an inotify watch per directory
//! git does not ignore on Linux. The watch's thread notes the repository
//! and wakes the window; the git view refreshes it once its last refresh
//! rested ([`Watches::due`]).
//!
//! A watch stands in for polling ([`Watches::covers`]) only while it sees
//! every change: not for a linked worktree or a submodule (their git
//! directory is elsewhere), on a volume whose changes the OS does not
//! report, nor for a repository with more directories than inotify should
//! spend on it; those keep being polled.

use std::{sync::Arc, time::Duration};

use parking_lot::Mutex;
use stencil_files::watch::RepoWatch;
use stencil_git::repos::{Place, Repos};
use stencil_thread::Wake;
use web_time::Instant;

/// How long the OS gathers a burst of changes into one report.
const LATENCY: Duration = Duration::from_millis(150);

/// The watches of the repositories git views show on this machine
/// ([`crate::session::Session::gitwatch`]).
#[derive(Default)]
pub struct Watches {
	/// One per watched root; `None` where it could not start.
	watches: Vec<(Place, Option<RepoWatch>)>,
	/// Roots a watch saw change, filled on the watches' threads.
	changed: Arc<Mutex<Vec<Place>>>,
	/// Changed roots whose last refresh had not rested yet.
	pending: Vec<Place>,
}

impl Watches {
	/// Watches each of `roots` (shown in git views, on this machine, not lent
	/// to the Files engine) and stops watching the others; `wake` wakes the
	/// window when one changes.
	pub fn sync(&mut self, roots: &[Place], wake: &Wake) {
		self.watches.retain(|(place, _)| roots.contains(place));
		self.pending.retain(|place| roots.contains(place));
		for place in roots {
			if self.watches.iter().any(|(at, _)| at == place) {
				continue;
			}
			let (changed, wake, at) = (Arc::clone(&self.changed), wake.clone(), place.clone());
			let watch = RepoWatch::start(&place.root, LATENCY, move || {
				let mut seen = changed.lock();
				if !seen.contains(&at) {
					seen.push(at.clone());
				}
				drop(seen);
				wake.wake();
			});
			match watch {
				Ok(watch) => {
					tracing::debug!(root = %place.root.display(), "repository watch started");
					self.watches.push((place.clone(), Some(watch)));
				},
				Err(error) => {
					tracing::debug!(root = %place.root.display(), %error, "repository polled");
					self.watches.push((place.clone(), None));
				},
			}
		}
	}

	/// Whether `root`'s watch sees every change of it, so neither the git
	/// view nor the pane headers need to poll it.
	pub fn covers(&self, root: &Place) -> bool {
		self
			.watches
			.iter()
			.any(|(at, watch)| at == root && watch.as_ref().is_some_and(RepoWatch::live))
	}

	/// The changed roots to refresh now: those whose last refresh rested
	/// ([`stencil_git::repo::RepoSession::poll_due`]); the rest wait
	/// ([`Self::waiting`]).
	pub fn due(&mut self, repos: &Repos, now: Instant) -> Vec<Place> {
		for place in self.changed.lock().drain(..) {
			if !self.pending.contains(&place) {
				self.pending.push(place);
			}
		}
		let mut due = Vec::new();
		self.pending.retain(|place| match repos.get(place) {
			Some(repo) if !repo.poll_due(now) => true,
			Some(_) => {
				due.push(place.clone());
				false
			},
			None => false,
		});
		due
	}

	/// Whether changed roots wait for their last refresh to rest.
	pub fn waiting(&self) -> bool {
		!self.pending.is_empty()
	}
}
