//! Commits a surface view asks the window about ([`Output::ReadCommit`],
//! [`Output::OpenCommit`]).
//!
//! A commit chip in a chat's Markdown (`` `f474651040` ``) names a commit of
//! the repository at its pane's working directory. Each request looks the
//! commit up off the window's thread (`Qos::Utility`): the repository
//! holding the pane's directory ([`surface_media::place`], on this machine
//! only), then the commit's detail
//! ([`stencil_git::read::commit_detail`]). A lookup goes back to the view
//! that asked as a [`CommitCard`] ([`View::commit_read`]); an open shows the
//! commit over the tab: a git block on the repository as the tab's glimpse
//! (`view::glimpse`: Esc or a press outside closes it) with the commit
//! selected, its inspector showing its message, author, date and files, and
//! its first file's diff beside them ([`follow`]: the commit is selected
//! once the repository opens, the diff opened once the commit's detail is
//! read). With no repository there, an unknown hash or the
//! pane on another machine, a lookup answers `None` and an open does
//! nothing.
//!
//! [`Output::ReadCommit`]: stencil_surface::Output::ReadCommit
//! [`Output::OpenCommit`]: stencil_surface::Output::OpenCommit
//! [`View::commit_read`]: stencil_surface::View::commit_read

#[cfg(desktop)]
use std::path::{Path, PathBuf};

#[cfg(desktop)]
use stencil_git::repos::Place;
use stencil_surface::{CommitCard, ReadId};
use stencil_term::SurfaceId;

use super::Tern;
#[cfg(desktop)]
use super::{services::Capability, surface_media};
#[cfg(desktop)]
use crate::session::file::Where;

/// The lookups under way.
#[derive(Default)]
pub struct SurfaceCommits {
	/// Each lookup: who asked, and where its answer comes.
	#[cfg(desktop)]
	asked:  Vec<(Want, flume::Receiver<Option<Found>>)>,
	/// The commit opened last, until its first file's diff shows
	/// ([`follow`]).
	#[cfg(desktop)]
	showing: Option<Showing>,
}

/// A commit opened over the tab: the repository it is in, its full id, and
/// whether it is selected there yet.
#[cfg(desktop)]
struct Showing {
	place:    Place,
	id:       String,
	selected: bool,
}

/// Who asked about a commit.
#[cfg(desktop)]
enum Want {
	/// Surface `surface` of pane `pane`, under `id`, for a chip's card.
	Card {
		pane:    u64,
		surface: SurfaceId,
		id:      ReadId,
	},
	/// A chip clicked, to show the commit.
	Open,
}

/// What a lookup found: the repository's root and the commit.
#[cfg(desktop)]
struct Found {
	root: PathBuf,
	card: CommitCard,
}

/// Looks up commit `hash` for read `id` of surface `surface` of pane `pane`.
#[cfg(desktop)]
pub fn read(app: &mut Tern, pane: u64, surface: SurfaceId, id: ReadId, hash: String) {
	match local_dir(app, pane) {
		Some(dir) => spawn(app, dir, hash, Want::Card { pane, surface, id }),
		None => {
			if give(app, pane, surface, id, None) {
				app.render();
			}
		},
	}
}

/// No local git off desktop: no commit is found.
#[cfg(not(desktop))]
pub fn read(app: &mut Tern, pane: u64, surface: SurfaceId, id: ReadId, _hash: String) {
	if give(app, pane, surface, id, None) {
		app.render();
	}
}

/// Shows commit `hash` of pane `pane`'s repository in its git view, once
/// found.
#[cfg(desktop)]
pub fn open(app: &mut Tern, pane: u64, hash: String) {
	if let Some(dir) = local_dir(app, pane) {
		spawn(app, dir, hash, Want::Open);
	}
}

/// No local git off desktop: nothing opens.
#[cfg(not(desktop))]
pub fn open(_app: &mut Tern, _pane: u64, _hash: String) {}

/// Pane `pane`'s working directory, when it is on this machine.
#[cfg(desktop)]
fn local_dir(app: &Tern, pane: u64) -> Option<PathBuf> {
	let (host, dir) = surface_media::place(app, pane).ok()?;
	crate::session::hosts::on_this_machine(host).then_some(dir)
}

/// Looks up `hash` in the repository holding `dir` off the window's thread,
/// for `want`.
#[cfg(desktop)]
fn spawn(app: &mut Tern, dir: PathBuf, hash: String, want: Want) {
	let (tx, rx) = flume::bounded(1);
	let wake = app.session.waker_for(Capability::Files);
	stencil_thread::pool(stencil_thread::Qos::Utility).spawn(move || {
		if tx.send(look_up(&dir, &hash)).is_ok() {
			wake.wake();
		}
	});
	app.surface_commits.asked.push((want, rx));
}

/// Commit `hash` of the repository holding `dir`, with its changes counted.
#[cfg(desktop)]
fn look_up(dir: &Path, hash: &str) -> Option<Found> {
	let repo = stencil_git::Repo::open(dir, stencil_git::GitConfig::default()).ok()?;
	let detail = stencil_git::read::commit_detail(&repo, hash, false)
		.inspect_err(|error| tracing::debug!(hash, %error, "commit chip names no commit"))
		.ok()?;
	let (adds, dels) = detail.files.iter().fold((0_u32, 0_u32), |(adds, dels), f| {
		(adds.saturating_add(f.adds), dels.saturating_add(f.dels))
	});
	Some(Found {
		root: repo.root,
		card: CommitCard {
			files: u32::try_from(detail.files.len()).unwrap_or(u32::MAX),
			adds,
			dels,
			id: detail.id,
			author: detail.author,
			time: detail.time,
			subject: detail.subject,
		},
	})
}

/// Hands the lookups that ended to whoever asked, and follows the commit
/// opened last ([`follow`]).
#[cfg(desktop)]
pub fn poll(app: &mut Tern) {
	let mut changed = follow(app);
	let asked = &mut app.surface_commits.asked;
	let mut ended = Vec::new();
	let mut at = 0;
	while at < asked.len() {
		match asked[at].1.try_recv() {
			Err(flume::TryRecvError::Empty) => at += 1,
			found => ended.push((asked.swap_remove(at).0, found.ok().flatten())),
		}
	}
	for (want, found) in ended {
		changed |= match want {
			Want::Card { pane, surface, id } => give(app, pane, surface, id, found.map(|f| f.card)),
			Want::Open => found.is_some_and(|f| show(app, f.root, f.card.id)),
		};
	}
	if changed {
		app.render();
	}
}

/// Opens a git block on the repository at `root` over the tab (its
/// glimpse), focused, with commit `id` selected; false when `root` turned
/// out not to be a repository.
#[cfg(desktop)]
fn show(app: &mut Tern, root: PathBuf, id: String) -> bool {
	let place = Place::local(dunce::canonicalize(&root).unwrap_or(root));
	let Ok(place) = super::git::block_root(app, &place) else {
		return false;
	};
	let git = app.session.new_git(place.clone(), Where::Glimpse);
	app.session.focus(git);
	app.surface_commits.showing = Some(Showing { place, id, selected: false });
	follow(app);
	true
}

/// Takes the commit opened last a step on: selects it once its repository
/// is open, then opens its first file's diff once its detail is read (none
/// for a commit changing no file); it is let go once the selection moved
/// to something else. True when the repository changed.
#[cfg(desktop)]
fn follow(app: &mut Tern) -> bool {
	use stencil_git::{
		model::{DiffRequest, Scope},
		repo::{OpenMode, Selection},
	};

	let Some(s) = app.surface_commits.showing.as_ref() else {
		return false;
	};
	let Some(repo) = app.session.repos.get(&s.place) else {
		return false;
	};
	if !s.selected {
		let (place, id) = (s.place.clone(), s.id.clone());
		app.session
			.repos
			.with(&place, |repo, _| repo.select_commit(&id, false, false));
		if let Some(s) = app.surface_commits.showing.as_mut() {
			s.selected = true;
		}
		return true;
	}
	let selected = matches!(&repo.sel, Selection::Commits { ids, .. } if *ids == [s.id.as_str()]);
	let request = match repo.detail.as_ref().filter(|d| d.id == s.id) {
		Some(detail) => detail.files.first().map(|f| DiffRequest {
			path:       f.path.clone(),
			old_path:   f.old_path.clone(),
			scope:      Scope::Commit(s.id.clone()),
			whitespace: Default::default(),
		}),
		None if selected => return false,
		None => None,
	};
	let Some(Showing { place, .. }) = app.surface_commits.showing.take() else {
		return false;
	};
	let Some(request) = request.filter(|_| selected) else {
		return false;
	};
	app.session
		.repos
		.with(&place, |repo, _| repo.open_file(request, OpenMode::Diff));
	true
}

/// Whether every lookup asked came back and the commit opened last shows
/// its diff (`media wait` waits for it).
#[cfg(desktop)]
pub const fn settled(app: &Tern) -> bool {
	app.surface_commits.asked.is_empty() && app.surface_commits.showing.is_none()
}

/// No lookups run off desktop.
#[cfg(not(desktop))]
pub const fn settled(_app: &Tern) -> bool {
	true
}

/// Hands lookup `id`'s answer to surface `surface` of pane `pane`, when its
/// view is still there.
fn give(app: &mut Tern, pane: u64, surface: SurfaceId, id: ReadId, card: Option<CommitCard>) -> bool {
	app.stage
		.surfaces_only_mut(pane)
		.is_some_and(|views| views.commit_read(surface, id, card))
}
