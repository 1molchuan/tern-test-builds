//! File watches for the repositories git views show on this machine: a
//! change in one refreshes it, so a watched repository is not polled.
//!
//! The Files engine already watches the repository it lends its status runs
//! to ([`crate::filetree::lend`]); every other repository a git view shows on
//! this machine gets a watch of its own here while it shows. A change counts
//! as the engine counts it: anything in the worktree git does not ignore,
//! and in the git directory what moves the index, `HEAD`, refs or a merge
//! ([`stencil_files::watch::git_state_changed`]). The watch's thread notes
//! the repository and wakes the window; the git view refreshes it once its
//! last refresh rested ([`Watches::due`]).
//!
//! A watch stands in for polling ([`Watches::covers`]) only where one OS
//! watch covers the whole tree (macOS, Windows), the git directory lies
//! inside the worktree (not a linked worktree's or a submodule's, whose
//! index and refs move elsewhere) and the OS reports the volume's changes;
//! elsewhere the view keeps polling. Ignore rules are read as the watch
//! starts: a change only a newer rule would count shows by the view's slow
//! safety poll.

use std::{path::Path, sync::Arc, time::Duration};

use parking_lot::Mutex;
use stencil_files::{
	proto::rel_of,
	watch::{self, Event, TreeWatch},
};
use stencil_git::repos::{Place, Repos};
use stencil_thread::Wake;
use stencil_vcs::git::{Excludes, GitRepo};
use web_time::Instant;

/// How long the OS gathers a burst of changes into one report.
const LATENCY: Duration = Duration::from_millis(150);

/// The watches of the repositories git views show on this machine
/// ([`crate::session::Session::gitwatch`]).
#[derive(Default)]
pub struct Watches {
	/// One per watched root; `None` where a watch cannot stand in for
	/// polling.
	watches: Vec<(Place, Option<TreeWatch>)>,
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
			if !self.watches.iter().any(|(at, _)| at == place) {
				let tree = start(place.clone(), Arc::clone(&self.changed), wake.clone());
				tracing::debug!(root = %place.root.display(), live = tree.is_some(), "repository watch");
				self.watches.push((place.clone(), tree));
			}
		}
	}

	/// Whether `root`'s watch sees every change of it, so neither the git
	/// view nor the pane headers need to poll it.
	pub fn covers(&self, root: &Place) -> bool {
		self
			.watches
			.iter()
			.any(|(at, tree)| at == root && tree.as_ref().is_some_and(TreeWatch::live))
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

/// Starts watching `place` where a watch can stand in for polling it.
fn start(place: Place, changed: Arc<Mutex<Vec<Place>>>, wake: Wake) -> Option<TreeWatch> {
	// The OS reports resolved paths.
	let root = std::fs::canonicalize(&place.root).ok()?;
	if !root.join(".git").is_dir() {
		return None;
	}
	let mut excludes = GitRepo::discover(&root)
		.ok()
		.flatten()
		.and_then(|git| git.excludes().ok());
	let at = root.clone();
	let tree = watch::tree(&root, LATENCY, move |events: Vec<Event>| {
		if events
			.iter()
			.any(|event| counts(&at, event, excludes.as_mut()))
		{
			let mut seen = changed.lock();
			if !seen.contains(&place) {
				seen.push(place.clone());
			}
			drop(seen);
			wake.wake();
		}
	})
	.ok()?;
	tree.recursive().then_some(tree)
}

/// Whether `event` in the worktree at `root` can change what `git status`
/// reports there.
fn counts(root: &Path, event: &Event, excludes: Option<&mut Excludes>) -> bool {
	let (Event::Dir(path) | Event::File(path) | Event::Removed(path)) = event else {
		// Changes were lost.
		return true;
	};
	// The root itself moved or went away.
	let Some(rel) = rel_of(root, path) else {
		return true;
	};
	if rel == b".git" || rel.starts_with(b".git/") {
		return watch::git_state_changed(&rel);
	}
	rel.is_empty() || !excludes.is_some_and(|ex| ex.is_ignored(&rel, matches!(event, Event::Dir(_))))
}

#[cfg(test)]
mod tests {
	use std::process::Command;

	use super::*;

	#[test]
	fn changes_count_unless_ignored_or_inside_git_objects() {
		let dir = tempfile::tempdir().expect("a directory");
		let root = std::fs::canonicalize(dir.path()).expect("its real path");
		let git = |args: &[&str]| {
			let ok = Command::new("git")
				.args(args)
				.current_dir(&root)
				.output()
				.expect("git runs")
				.status
				.success();
			assert!(ok, "git {args:?}");
		};
		git(&["init", "-q"]);
		std::fs::write(root.join(".gitignore"), "target/\n").expect("the ignore file");
		std::fs::create_dir_all(root.join("target/debug")).expect("an ignored folder");
		std::fs::create_dir_all(root.join("src")).expect("a folder");
		let mut excludes = GitRepo::discover(&root)
			.expect("discovery")
			.expect("a repository")
			.excludes()
			.expect("its ignore rules");
		let mut counts = |event: Event| counts(&root, &event, Some(&mut excludes));

		assert!(counts(Event::Dir(root.join("src"))));
		assert!(counts(Event::File(root.join("src/main.rs"))));
		assert!(counts(Event::Dir(root.clone())), "the root's own entries");
		assert!(!counts(Event::Dir(root.join("target/debug"))), "an ignored folder");
		assert!(!counts(Event::File(root.join("target/debug/out.o"))));
		assert!(counts(Event::File(root.join(".git/index"))));
		assert!(counts(Event::Dir(root.join(".git/refs/heads"))));
		assert!(!counts(Event::Dir(root.join(".git/objects/ab"))), "objects alone move nothing");
		assert!(counts(Event::Rescan(root.join("src"))), "lost changes");
	}
}
