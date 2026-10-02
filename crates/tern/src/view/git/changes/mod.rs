//! The Files pane's Changes tab: the working tree of the repository the
//! pane follows ([`git::focused_root`]).
//!
//! Unstaged and staged lists ([`wip`], rows from [`files`], shared with
//! the git blocks' inspectors) with the [`composer`] docked under them.
//! Clicking a file opens its diff in a git block on the repository (one
//! drawn in the tab, else a new one beside the focused pane); the diff
//! surface stages lines. Selecting the working tree's row in a block's
//! graph shows this tab ([`show`]).
//!
//! Like the inspector it keeps what it last rendered: the frame (header
//! and body) rebuilds only when its model changes, list rows only when
//! their window, marks or items change, and the composer's fields only
//! when the repository's composer stamp moves, so a render never
//! overwrites what the user is typing.
//!
//! DOM (in the pane's `div.ft-tab.changes`):
//!
//! ```text
//! div.ki.gb-changes
//!   div.ki-head     eyebrow (branch) · Path / Tree · stash
//!   div.ki-scroll   operation and AI staging banners · Unstaged · Staged
//!   div.ki-foot     the composer
//! ```

mod composer;
pub mod files;
mod wip;

use std::path::{Path, PathBuf};

use stencil_git::{ops::Op, repo::Selection};
use stencil_ui::{NodeId, ScrollBehavior, ui};

use super::{Origin, dialog::Form, fmt};
use crate::{
	filetree::FilesTab,
	view::{Tern, files::tab_body, git},
};

/// The mounted Changes tab.
#[derive(Default)]
pub struct Changes {
	/// Mounted (the Files pane mounted its body).
	mounted:                         bool,
	/// The repository shown: the followed checkout's, once open.
	pub(in crate::view::git) root:  Option<PathBuf>,
	/// The followed directory and what opening it gave (its repository's
	/// root, or why not), so a failure is not retried every render.
	resolved:                        Option<(PathBuf, Result<PathBuf, String>)>,
	/// `.ki-head`: eyebrow and actions.
	head:                            NodeId,
	/// `.ki-foot`: the composer host.
	foot:                            NodeId,
	/// The file lists (and the `.ki-scroll` they are in).
	pub(in crate::view::git) lists: files::Lists,
	/// What the frame last showed, for which repository.
	shown:                           Option<(PathBuf, View)>,
	/// The mounted composer.
	composer:                        Option<composer::Refs>,
	/// The AI staging banner's progress line, while it runs.
	stage_line:                      Option<NodeId>,
	/// The progress text it shows.
	stage_text:                      String,
}

/// What the header and body show.
#[derive(Clone, Debug, PartialEq, Eq)]
enum View {
	/// The repository is opening.
	Opening,
	/// It could not open.
	Failed(String),
	/// The working tree.
	Wip(wip::WipFrame),
}

/// Mounts the tab's header, body and footer into the pane's Changes host.
pub fn mount(app: &mut Tern) {
	let host = tab_body(app, FilesTab::Changes);
	let r = ui!(&mut app.ui, host =>
		<div class="ki gb-changes">
			<div ref=head class="ki-head"/>
			<div ref=scroll class="ki-scroll" on:scroll={|app: &mut Tern, _| files::refill(app, files::Sheet::Changes)}/>
			<div ref=foot class="ki-foot"/>
		</div>
	);
	let c = &mut app.git.changes;
	c.mounted = true;
	c.head = r.head;
	c.lists.scroll = r.scroll;
	c.foot = r.foot;
	let _ = r.root;
}

/// Syncs the tab with the followed repository while it shows.
pub fn sync(app: &mut Tern) {
	if !app.git.changes.mounted
		|| !crate::view::files::is_open(app)
		|| crate::view::files::tab(app) != FilesTab::Changes
	{
		app.git.changes.root = None;
		return;
	}
	let next = git::focused_root(app).map(|followed| {
		let resolved = resolve(app, &followed);
		// A provisional (cached) snapshot refuses changes: the lists show
		// once the repository is read.
		let view = match &resolved {
			Ok(root) => match app.session.repos.get(root) {
				Some(repo) if repo.ready => {
					View::Wip(wip::frame(repo, app.session.settings.git.path_tree))
				},
				_ => View::Opening,
			},
			Err(error) => View::Failed(error.clone()),
		};
		(resolved.unwrap_or(followed), view)
	});
	app.git.changes.root = next
		.as_ref()
		.filter(|(_, v)| !matches!(v, View::Failed(_)))
		.map(|(root, _)| root.clone());
	if next != app.git.changes.shown {
		let subject = |s: &Option<(PathBuf, View)>| {
			s.as_ref()
				.map(|(root, view)| (root.clone(), std::mem::discriminant(view)))
		};
		let moved = subject(&next) != subject(&app.git.changes.shown);
		rebuild(app, next.as_ref(), moved);
		app.git.changes.shown = next;
	}
	composer::sync(app);
	wip::sync_progress(app);
	files::refill(app, files::Sheet::Changes);
}

/// Opens the repository holding `followed` (once; a failure is kept for
/// that directory): its root, or why not.
fn resolve(app: &mut Tern, followed: &Path) -> Result<PathBuf, String> {
	if let Some((dir, resolved)) = &app.git.changes.resolved
		&& dir == followed
	{
		match resolved {
			Ok(root) if app.session.repos.get(root).is_some() => return Ok(root.clone()),
			Ok(_) => {},
			Err(error) => return Err(error.clone()),
		}
	}
	let resolved = app.session.repos.open(followed);
	app.git.changes.resolved = Some((followed.to_path_buf(), resolved.clone()));
	resolved
}

/// Rebuilds the header and body for `next`; `moved` (another repository)
/// scrolls to the top, animates the body in and remounts the composer.
fn rebuild(app: &mut Tern, next: Option<&(PathBuf, View)>, moved: bool) {
	let c = &mut app.git.changes;
	let (head, scroll) = (c.head, c.lists.scroll);
	c.lists.clear();
	c.stage_line = None;
	if moved {
		composer::unmount(app);
	}
	app.ui.clear_children(head);
	app.ui.clear_children(scroll);
	app.ui.toggle_class(scroll, "enter", moved);
	if moved {
		app.ui.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	match next {
		None => {},
		Some((root, View::Opening)) => {
			card(app, "Reading the repository…", &root.display().to_string());
		},
		Some((_, View::Failed(error))) => card(app, "Not a git repository", error),
		Some((_, View::Wip(w))) => wip::mount(app, w),
	}
}

/// A calm card in the body: `title` over `sub`.
fn card(app: &mut Tern, title: &str, sub: &str) {
	let scroll = app.git.changes.lists.scroll;
	ui!(&mut app.ui, scroll =>
		<section class="ki-empty">
			<div class="t">{title.to_owned()}</div>
			<div class="s">{sub.to_owned()}</div>
		</section>
	);
}

/// The repository the tab shows, as the origin of its actions.
fn origin(app: &Tern) -> Option<Origin> {
	app.git.changes.root.clone().map(Origin::repo)
}

/// Opens the Files pane on the Changes tab for `origin`'s repository: the
/// tab follows the focused block or checkout, so another repository's
/// block (the origin's, else one drawn in the tab) takes focus first.
pub fn show(app: &mut Tern, origin: &Origin) {
	if git::focused_root(app).as_deref() != Some(origin.root.as_path())
		&& let Some(id) = origin
			.block
			.or_else(|| git::block_for(app, &origin.root))
	{
		app.session.focus(id);
	}
	crate::view::files::show_tab(app, FilesTab::Changes);
}

/// `c`: selects the working tree, shows the Changes tab and focuses the
/// commit summary.
pub fn focus_composer(app: &mut Tern, origin: &Origin) {
	app.session.repos.with(&origin.root, |repo, _| {
		if repo.sel != Selection::Wip {
			repo.select_wip();
		}
	});
	show(app, origin);
	if let Some(r) = &app.git.changes.composer {
		let summary = r.summary();
		app.ui.focus(summary);
	}
}

/// Whether keyboard focus is in the Changes tab.
pub fn has_focus(app: &Tern) -> bool {
	let host = tab_body(app, FilesTab::Changes);
	app.git.changes.mounted
		&& app
			.ui
			.focused()
			.is_some_and(|f| f == host || app.ui.ancestors(f).any(|a| a == host))
}

/// Asks before discarding the unstaged changes of `paths` in `origin`'s
/// repository.
pub fn confirm_discard(app: &mut Tern, origin: &Origin, paths: &[String]) {
	let title = match paths {
		[one] => format!("Discard changes to {}?", fmt::split_path(one).1),
		_ => format!("Discard changes to {}?", fmt::count(paths.len(), "file", "files")),
	};
	super::dialog::open(app, origin, Form::Confirm {
		title,
		body: String::from(
			"The files return to their staged state; untracked files are deleted. This cannot be \
			 undone.",
		),
		action: String::from("Discard"),
		danger: true,
		op: Op::Discard(paths.to_vec()),
	});
}

#[cfg(test)]
mod tests {
	use std::{
		process::Command,
		sync::Arc,
		time::{Duration, Instant},
	};

	use stencil_git::repo::RepoSession;
	use stencil_ui::{InputEvent, Key, Modifiers, Ui};

	use super::*;
	use crate::{session::Session, settings::Settings};

	/// A throwaway repository: one commit, then `staged.txt` staged.
	struct TempRepo(PathBuf);

	impl TempRepo {
		fn new(name: &str) -> Self {
			let dir = std::env::temp_dir().join(format!("gb-changes-{name}-{}", std::process::id()));
			let _ = std::fs::remove_dir_all(&dir);
			std::fs::create_dir_all(&dir).expect("temp dir");
			let repo = Self(dir);
			repo.git(&["init", "-q", "-b", "main"]);
			repo.git(&["config", "user.name", "Test"]);
			repo.git(&["config", "user.email", "test@example.com"]);
			repo.git(&["config", "commit.gpgsign", "false"]);
			std::fs::write(repo.0.join("a.txt"), "a\n").expect("write");
			repo.git(&["add", "a.txt"]);
			repo.git(&["commit", "-q", "-m", "first"]);
			std::fs::write(repo.0.join("staged.txt"), "new\n").expect("write");
			repo.git(&["add", "staged.txt"]);
			repo
		}

		fn git(&self, args: &[&str]) -> String {
			let out = Command::new("git")
				.args(args)
				.current_dir(&self.0)
				.output()
				.expect("git runs");
			assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
			String::from_utf8_lossy(&out.stdout).into_owned()
		}
	}

	impl Drop for TempRepo {
		fn drop(&mut self) {
			let _ = std::fs::remove_dir_all(&self.0);
		}
	}

	/// A headless window whose block starts in `root`, the Files pane on
	/// the Changes tab once the repository is read.
	fn changes_app(root: &Path) -> Tern {
		let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
		let mut app = Tern::new(Session::new(settings, root.to_path_buf(), true));
		app.session.set_wake(Arc::new(|| {}));
		app.ui.set_viewport(1440.0, 900.0, 1.0);
		crate::view::files::show_tab(&mut app, FilesTab::Changes);
		settle(&mut app, |app| app.git.changes.composer.is_some());
		app
	}

	/// Polls background results until `done` holds.
	fn settle(app: &mut Tern, done: impl Fn(&Tern) -> bool) {
		let start = Instant::now();
		while !done(app) {
			assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for the worker");
			std::thread::sleep(Duration::from_millis(10));
			app.poll();
			app.render();
		}
	}

	fn shown_repo(app: &Tern) -> &RepoSession {
		let root = app.git.changes.root.as_ref().expect("the tab shows a repository");
		app.session.repos.get(root).expect("the repository is open")
	}

	fn input(app: &mut Tern, event: InputEvent) {
		Ui::handle_input(app, |app: &mut Tern| &mut app.ui, event);
	}

	fn summary_field(app: &Tern) -> NodeId {
		app.git
			.changes
			.composer
			.as_ref()
			.expect("the working tree mounts the composer")
			.summary()
	}

	#[test]
	fn renders_rewrite_the_fields_only_when_the_stamp_moves() {
		let repo = TempRepo::new("stamp");
		let mut app = changes_app(&repo.0);
		let field = summary_field(&app);
		app.ui.focus(field);
		input(&mut app, InputEvent::Text(String::from("fix: typed")));
		assert_eq!(shown_repo(&app).composer.summary, "fix: typed");

		// The repository's value moving without a stamp change (a render
		// racing the user's typing) leaves the field alone.
		let root = app.git.changes.root.clone().expect("a repository");
		app.session.repos.with(&root, |r, _| r.composer.summary = String::from("stale"));
		app.render();
		app.render();
		assert_eq!(app.ui.input_value(field), "fix: typed");

		// Prefill / AI / clearing bump the stamp: the field follows.
		app.session.repos.with(&root, |r, _| {
			r.composer.summary = String::from("prefilled");
			r.composer.stamp += 1;
		});
		app.render();
		assert_eq!(app.ui.input_value(field), "prefilled");
	}

	#[test]
	fn cmd_enter_commits_the_staged_files_and_clears_the_composer() {
		let repo = TempRepo::new("commit");
		let mut app = changes_app(&repo.0);
		let field = summary_field(&app);
		app.ui.focus(field);
		input(&mut app, InputEvent::Text(String::from("add staged file")));
		let meta = Modifiers { meta: true, ..Modifiers::default() };
		input(&mut app, InputEvent::KeyDown {
			key:      Key::Enter,
			mods:     meta,
			repeat:   false,
			physical: Default::default(),
		});
		settle(&mut app, |app| {
			let r = shown_repo(app);
			r.composer.summary.is_empty() && r.running.is_empty()
		});
		app.render();
		assert_eq!(app.ui.input_value(field), "");
		assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "add staged file");
		assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
	}
}
