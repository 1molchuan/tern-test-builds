//! Git blocks in the session.
//!
//! Which repository each shows ([`GitBlock`],
//! kept with the structure so every window and the next launch show it
//! again) and the repositories the window has open
//! (`stencil_git::repos::Repos`, `Session::repos`).
//!
//! The view is `crate::view::git`; a repository's state (snapshot,
//! selection, open file) is one `stencil_git::repo::RepoSession` per root,
//! shared by every block and Files tab showing that repository. A browser
//! tab or iOS window runs no git itself: its repositories run on their
//! hosts' daemons (`super::hosts`'s `link_git`).

#[cfg(native)]
use std::path::Path;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use stencil_git::{
	model::ReviewSource,
	notes::Level,
	repos::{Place, Polled, Repos},
	settings::GitSettings,
};
use stencil_thread::Later;

use super::{Body, Pane};

/// The open repository on this machine at `root`, however it was spelled
/// when opened: a shell reports a directory as it resolved it
/// (`/private/tmp/x`), a git view keeps the path it opened (`/tmp/x`).
/// Resolves links only when no repository is open at `root` as written.
#[cfg(native)]
pub fn local_repo_at(repos: &Repos, root: &Path) -> Option<Place> {
	let exact = Place::local(root.to_path_buf());
	if repos.get(&exact).is_some() {
		return Some(exact);
	}
	let real = std::fs::canonicalize(root).ok()?;
	repos
		.roots()
		.find(|place| {
			place.host == super::hosts::LOCAL
				&& std::fs::canonicalize(&place.root).is_ok_and(|other| other == real)
		})
		.cloned()
}

/// What a git block shows: the repository at `root`, and the ones it
/// showed before it went there (a linked worktree opened from its graph),
/// for its Back button.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitBlock {
	/// The repository's worktree root.
	pub root:   PathBuf,
	/// Roots shown before, newest last.
	#[serde(default, skip_serializing_if = "Vec::is_empty")]
	pub back:   Vec<PathBuf>,
	/// A review (`view::git::review`): the working tree's changes or what
	/// [`Self::source`] holds, diffs and files, no graph, toolbar or
	/// composer.
	#[serde(default, skip_serializing_if = "std::ops::Not::not")]
	pub review: bool,
	/// What a review reads instead of the working tree: a branch against
	/// its base, a pull request's, a commit or a range of them.
	#[serde(default, skip_serializing_if = "Option::is_none")]
	pub source: Option<ReviewSource>,
}

impl GitBlock {
	/// The repository's name: its root directory's.
	pub fn name(&self) -> &str {
		self
			.root
			.file_name()
			.and_then(|n| n.to_str())
			.unwrap_or("Repository")
	}
}

impl Pane {
	/// A git block on `block`'s repository, in its root.
	pub(super) fn git_block(id: u64, block: GitBlock) -> Self {
		let cwd = block.root.clone();
		Self { body: Body::Git(block), ..Self::new(id, cwd, None) }
	}

	/// A git block's repository.
	pub const fn git(&self) -> Option<&GitBlock> {
		match &self.body {
			Body::Git(block) => Some(block),
			_ => None,
		}
	}

	/// A git block's repository, mutably.
	pub const fn git_mut(&mut self) -> Option<&mut GitBlock> {
		match &mut self.body {
			Body::Git(block) => Some(block),
			_ => None,
		}
	}
}

/// The window's repositories over `settings`. When this machine runs git
/// ([`super::hosts::runs_git_here`]), its own run in process, caching
/// snapshots under Tern's cache directory unless `ephemeral` (headless
/// sessions cache nothing), with AI help from Tern's or the user's omp
/// ([`crate::omp::command`]); every other host's run through its link.
#[cfg(desktop)]
pub(super) fn repos(settings: &GitSettings, ephemeral: bool) -> Repos {
	let mut repos = Repos::new(settings, Later::default());
	if super::hosts::runs_git_here(super::hosts::LOCAL) {
		let cache = if ephemeral {
			None
		} else {
			stencil_sys::user::Env::current()
				.cache_dir("Tern")
				.map(|dir| dir.join("git"))
		};
		repos.run_here(cache, crate::omp::command);
	}
	repos
}

/// The window's repositories over `settings`: every host's run through its
/// link (this build runs no git of its own).
#[cfg(not(desktop))]
pub(super) fn repos(settings: &GitSettings, _ephemeral: bool) -> Repos {
	Repos::new(settings, Later::default())
}

impl super::Session {
	/// Opens a git block on the repository at `root` beside the focused pane
	/// (no tab open: a tab of its own); it takes focus. Returns its id.
	pub fn open_git(&mut self, root: Place) -> u64 {
		self.new_git(root, super::file::Where::Beside)
	}

	/// Opens a git block on `root`'s host using the native block placement
	/// vocabulary.
	pub fn new_git(&mut self, root: Place, how: super::file::Where) -> u64 {
		use super::{file::Where, hosts};

		if self.current_host() != root.host {
			self.switch_host(root.host);
		}
		if how == Where::Default
			&& let Some(id) = self.git_blocks(&root).first().copied()
		{
			self.focus(id);
			return id;
		}
		if let Where::Replace(id) = how
			&& hosts::host_of(id) == root.host
			&& self.pane(id).and_then(Pane::git).is_some()
		{
			self.navigate_git(id, root.root);
			self.focus(id);
			return id;
		}
		let focus = self.focus_id();
		let id = self.id_on(root.host);
		tracing::debug!(id, host = root.host, path = %root.root.display(), "git block opened");
		let block = GitBlock { root: root.root, back: Vec::new(), review: false, source: None };
		self.push_pane(Pane::git_block(id, block));
		self.put(focus, id, how);
		id
	}

	/// Opens a review of the repository at `root` (the Branch widget's
	/// click, palette › Review changes: its working tree; a commit menu's
	/// Review: `source`) as the active tab's glimpse, over the focused
	/// pane, and focuses it. Returns its id.
	pub fn review_git(&mut self, root: Place, source: Option<ReviewSource>) -> u64 {
		use super::file::Where;

		if self.current_host() != root.host {
			self.switch_host(root.host);
		}
		let focus = self.focus_id();
		let id = self.id_on(root.host);
		tracing::debug!(id, host = root.host, path = %root.root.display(), "git review opened");
		let block = GitBlock { root: root.root, back: Vec::new(), review: true, source };
		self.push_pane(Pane::git_block(id, block));
		self.put(focus, id, Where::Glimpse);
		self.focus(id);
		id
	}

	/// Has review `id` read `source` (`None`: the working tree).
	pub fn set_review_source(&mut self, id: u64, source: Option<ReviewSource>) {
		let Some(block) = self.pane_mut(id).and_then(Pane::git_mut) else {
			return;
		};
		if block.source == source {
			return;
		}
		tracing::debug!(id, ?source, "review source changed");
		block.source = source;
		self.touch();
	}

	/// Takes git block `id` to the repository at `root`, remembering where
	/// it was for [`Self::git_back`].
	pub fn navigate_git(&mut self, id: u64, root: PathBuf) {
		let Some(pane) = self.pane_mut(id) else {
			return;
		};
		let Body::Git(block) = &mut pane.body else {
			return;
		};
		if block.root == root {
			return;
		}
		let depth = block.back.len() + 1;
		tracing::debug!(id, path = %root.display(), depth, "git block navigated");
		let was = std::mem::replace(&mut block.root, root.clone());
		block.back.push(was);
		pane.dir.path = root;
		self.touch();
	}

	/// Puts git block `id`, opened on a directory before its worktree was
	/// found, on that worktree's `root` (no Back step: it is the same
	/// repository).
	pub fn resolve_git(&mut self, id: u64, root: PathBuf) {
		let Some(pane) = self.pane_mut(id) else {
			return;
		};
		let Body::Git(block) = &mut pane.body else {
			return;
		};
		if block.root == root {
			return;
		}
		tracing::debug!(id, path = %root.display(), "git block moved to its worktree root");
		block.root.clone_from(&root);
		pane.dir.path = root;
		self.touch();
	}

	/// Takes git block `id` back to the repository it showed before.
	pub fn git_back(&mut self, id: u64) {
		let Some(pane) = self.pane_mut(id) else {
			return;
		};
		let Body::Git(block) = &mut pane.body else {
			return;
		};
		let Some(root) = block.back.pop() else {
			return;
		};
		tracing::debug!(id, path = %root.display(), depth = block.back.len(), "git block went back");
		block.root.clone_from(&root);
		pane.dir.path = root;
		self.touch();
	}

	/// The git blocks of the active tab (in its splits or floating, zoomed
	/// away or not) showing the repository at `root`, the focused one first;
	/// reviews are not among them (they show no graph to open things in).
	pub fn git_blocks(&self, root: &Place) -> Vec<u64> {
		let Some(tab) = self.tab() else {
			return Vec::new();
		};
		let mut ids: Vec<u64> = tab
			.blocks()
			.into_iter()
			.filter(|&id| {
				super::hosts::host_of(id) == root.host
					&& self
						.pane(id)
						.and_then(Pane::git)
						.is_some_and(|g| g.root == root.root && !g.review)
			})
			.collect();
		ids.sort_by_key(|&id| id != tab.focus);
		ids
	}

	/// Applies git summaries and repository results without polling terminals.
	pub(crate) fn poll_git(&mut self) -> bool {
		self.watch_git();
		#[cfg(native)]
		let changed = self.git.poll();
		#[cfg(wasm)]
		let changed = false;
		// After the summaries this poll applied: the first one names the
		// branch, and the git reader wakes again only when one changes.
		self.watch_pulls();
		#[cfg(desktop)]
		let changed = self.pulls.poll() || changed;
		let changed = self.poll_repos() || changed;
		if changed {
			self.touch();
		}
		changed
	}

	/// Applies the repositories' background results: their notes become
	/// toasts, and a clone or init that finished opens a git block on it;
	/// a status read of the repository the Files pane lends its runs to
	/// goes to its engine ([`crate::filetree::lend`]). Says whether
	/// anything changed.
	pub(super) fn poll_repos(&mut self) -> bool {
		let _span = tracing::trace_span!("git_results").entered();
		let Polled { changed, created } = self.repos.poll();
		crate::filetree::lend::sync(self);
		let noted = self.toast_repo_notes();
		let opened = !created.is_empty();
		if opened {
			self.checkout_epoch += 1;
		}
		for root in created {
			self.open_git(root);
		}
		changed || noted || opened
	}

	/// Changes whenever Tern itself may have made or removed a checkout (a
	/// local command finished, a clone or init completed).
	pub const fn checkout_epoch(&self) -> u64 {
		self.checkout_epoch
	}

	/// Queues the repositories' new notes as toasts (the view shows them at
	/// its next render, so a handler's note shows at once); says whether
	/// there were any.
	pub fn toast_repo_notes(&mut self) -> bool {
		use stencil_kit::ToastLevel;

		let notes = self.repos.notes.take_fresh();
		let noted = !notes.is_empty();
		for note in notes {
			if let Some((place, commit)) = note.commit {
				self
					.out
					.commit_toasts
					.push((self.out.toasts.len(), place, commit));
			}
			self.out.toasts.push(super::Toast {
				level: match note.level {
					Level::Success => ToastLevel::Success,
					Level::Info => ToastLevel::Info,
					Level::Error => ToastLevel::Error,
				},
				text:  note.text,
				sub:   note.sub,
				pane:  None,
			});
		}
		noted
	}

	/// Keeps repositories needed by git blocks or visible repository views
	/// (Files git tabs and Git preferences), with a bounded grace period for
	/// repositories no view needs any more.
	pub fn retain_repos(&mut self, keep: &[Place]) {
		let shown: Vec<Place> = self
			.panes
			.iter()
			.filter_map(|p| {
				let block = p.git()?;
				Some(Place::new(super::hosts::host_of(p.id), block.root.clone()))
			})
			.collect();
		self
			.repos
			.retain(|root| shown.iter().chain(keep).any(|s| s == root));
	}
}
