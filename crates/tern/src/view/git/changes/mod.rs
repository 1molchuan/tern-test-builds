//! The working tree's sheet: its changes to stage and the commit composer.
//!
//! Unstaged and staged lists ([`wip`], rows from [`files`], shared with the
//! commit inspector) with the [`composer`] docked under them. It shows in a
//! git block's inspector while a working-tree row of its graph is selected
//! (the block's own working tree or a linked worktree's), and in the Files
//! pane's Changes tab (the repository the pane follows,
//! [`git::focused_root`]).
//!
//! Clicking a file opens its diff: in the block's diff surface when the
//! sheet is that block's own working tree, else in a git block on the
//! repository (one drawn in the tab, else a new one beside the focused
//! pane); the diff surface stages lines.
//!
//! Like the inspector it keeps what it last rendered: the frame (header
//! and body) rebuilds only when its model changes, list rows only when
//! their window, marks or items change, and the composer's fields only
//! when the repository's composer stamp moves (or, in a field without
//! focus, when another sheet's composer edited the message), so a render
//! never overwrites what the user is typing.
//!
//! DOM (`div.ki` in the block's `.gb-inspector`, or `div.ki.gb-changes` in
//! the pane's `div.ft-tab.changes`), `.ki-wip` while it shows a working
//! tree:
//!
//! ```text
//! div.ki.ki-wip
//!   div.ki-head     eyebrow · Path / Tree · stash
//!   div.ki-scroll   operation and AI staging banners · Unstaged · Staged
//!   div.ki-foot     the composer
//! ```

pub(super) mod composer;
pub mod files;
mod phone;
mod sheets;
mod swipe;
pub(super) mod wip;

use stencil_git::{
	ops::Op,
	repo::Selection,
	repos::{Opening, Place},
};
use stencil_kit::Empty;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, ScrollBehavior, ui};

use self::files::Sheet;
pub(super) use self::sheets::sync_peek;
use super::{Origin, dialog::Form, fmt, inspector};
use crate::{
	filetree::FilesTab,
	view::{Tern, files::tab_body, git},
};

/// A sheet's mounted parts: the Changes tab's, or a git block
/// inspector's (its commit frames use the header and lists too).
#[derive(Default)]
pub struct Panel {
	/// The repository shown, once open.
	pub(in crate::view::git) root: Option<Place>,
	/// `.ki-head`: eyebrow and actions.
	pub(in crate::view::git) head: NodeId,
	/// `.ki-foot`: the composer host.
	pub(in crate::view::git) foot: NodeId,
	/// The file lists (and the `.ki-scroll` they are in).
	pub(in crate::view::git) lists: files::Lists,
	/// The mounted composer.
	composer: Option<composer::Refs>,
	/// The AI staging banner's progress line, while it runs.
	stage_line: Option<NodeId>,
	/// The progress text it shows.
	stage_text: String,
}

impl Panel {
	/// Forgets what the body showed (the sheet is rebuilding); the
	/// composer stays.
	pub(in crate::view::git) fn clear(&mut self) {
		self.lists.clear();
		self.stage_line = None;
	}
}

/// The mounted Changes tab.
#[derive(Default)]
pub struct Changes {
	/// Mounted (the Files pane mounted its body).
	mounted: bool,
	/// Its sheet; the repository is the followed checkout's, once open.
	pub(in crate::view::git) panel: Panel,
	/// What the frame last showed, for which repository.
	shown: Option<(Place, View)>,
	/// The phone's row being swiped, or resting open on its actions.
	swipe: Option<swipe::Swipe>,
	/// A row whose swipe just ended: its lift's click opens nothing.
	swallow: Option<NodeId>,
	/// The phone's open file sheet, waiting for its first hunk.
	peek: Option<sheets::PeekHost>,
}

/// What a working-tree sheet shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::view::git) enum View {
	/// The repository is being found or read.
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
		<div class="ki gb-changes ki-wip">
			<div ref=head class="ki-head"/>
			<div ref=scroll class="ki-scroll"/>
			<div ref=foot class="ki-foot"/>
		</div>
	);
	let c = &mut app.git.changes;
	c.mounted = true;
	c.panel.head = r.head;
	c.panel.lists.scroll = r.scroll;
	c.panel.foot = r.foot;
	let _ = r.root;
}

/// Syncs the tab with the followed repository while it shows.
pub fn sync(app: &mut Tern) {
	let _span = tracing::trace_span!("git_changes_sync").entered();
	if !app.git.changes.mounted
		|| !crate::view::files::is_open(app)
		|| crate::view::files::tab(app) != FilesTab::Changes
	{
		app.git.changes.panel.root = None;
		return;
	}
	let next = git::focused_root(app).map(|dir| follow(app, dir));
	app.git.changes.panel.root = next
		.as_ref()
		.map(|(root, _)| root)
		.filter(|root| app.session.repos.get(root).is_some())
		.cloned();
	if next != app.git.changes.shown {
		let subject = |s: &Option<(Place, View)>| {
			s.as_ref()
				.map(|(root, view)| (root.clone(), std::mem::discriminant(view)))
		};
		let moved = subject(&next) != subject(&app.git.changes.shown);
		rebuild(app, next.as_ref(), moved);
		app.git.changes.shown = next;
	}
	sync_sheet(app, Sheet::Changes);
	files::refill(app, Sheet::Changes);
}

/// Brings `sheet`'s composer (there while it shows a read working tree)
/// and AI staging progress up to date.
pub(in crate::view::git) fn sync_sheet(app: &mut Tern, sheet: Sheet) {
	composer::sync(app, sheet);
	wip::sync_progress(app, sheet);
}

/// The repository at (or around) `dir`, opening it: its root once found,
/// and what its working tree's sheet shows.
pub(in crate::view::git) fn follow(app: &mut Tern, dir: Place) -> (Place, View) {
	match app.session.repos.open(&dir) {
		// A provisional (cached) snapshot refuses changes: the lists show
		// once the repository is read.
		Opening::Open(root) => {
			let view = match app.session.repos.get(&root) {
				Some(repo) if repo.ready => {
					View::Wip(wip::frame(repo, app.session.settings.git.path_tree))
				},
				_ => View::Opening,
			};
			(root, view)
		},
		Opening::Finding => (dir, View::Opening),
		Opening::Failed(error) => (dir, View::Failed(error)),
	}
}

/// Rebuilds the header and body for `next`; `moved` (another repository)
/// scrolls to the top, animates the body in and remounts the composer,
/// else the body stays where it was scrolled.
fn rebuild(app: &mut Tern, next: Option<&(Place, View)>, moved: bool) {
	let _span = tracing::trace_span!("git_changes_rebuild").entered();
	let host = tab_body(app, FilesTab::Changes);
	let kept = if moved {
		None
	} else {
		git::keep(&mut app.ui, host)
	};
	let p = &mut app.git.changes.panel;
	p.clear();
	let (head, scroll) = (p.head, p.lists.scroll);
	if moved {
		composer::unmount(app, Sheet::Changes);
	}
	let [left, top] = if moved {
		[0.0; 2]
	} else {
		app.ui.node(scroll).scroll
	};
	app.ui.clear_children(head);
	app.ui.clear_children(scroll);
	app.ui.toggle_class(scroll, "enter", moved);
	if let Some((root, view)) = next {
		// No branch tag: the pane is narrow, and the Refs tab and the
		// block's toolbar name the branch.
		let acts = inspector::eyebrow(&mut app.ui, head, Icon::Diff, "Working tree", "");
		mount_view(app, Sheet::Changes, acts, root, view);
	}
	// Mounting lays out the half-built body (a list measures its zoom),
	// clamping its offset.
	app.ui.scroll_to(scroll, left, top, ScrollBehavior::Instant);
	// The control focus was on (a list, a button) takes it again.
	git::refocus(&mut app.ui, host, kept);
}

/// Mounts `view` of `root`'s working tree into `sheet`'s body (cleared):
/// a card while it opens or when it cannot, else the lists; `acts`, the
/// header's actions group, takes the working tree's buttons.
pub(in crate::view::git) fn mount_view(
	app: &mut Tern,
	sheet: Sheet,
	acts: NodeId,
	root: &Place,
	view: &View,
) {
	match view {
		View::Opening => {
			card(app, sheet, "Reading the repository…", &fmt::root(root));
		},
		View::Failed(error) => card(app, sheet, git::CANNOT_OPEN, error),
		View::Wip(w) => wip::mount(app, sheet, acts, w),
	}
}

/// A calm card in `sheet`'s body: `title` over `sub`.
fn card(app: &mut Tern, sheet: Sheet, title: &str, sub: &str) {
	let Some(scroll) = sheet.panel(app).map(|p| p.lists.scroll) else {
		return;
	};
	Empty::default()
		.title(title)
		.body(sub)
		.skin(stencil_kit::EmptySkin {
			root: "ki-empty",
			title: "t",
			body: "s",
			..Default::default()
		})
		.mount(&mut app.ui, scroll);
}

/// Whether `sheet` shows a read working tree (its lists and composer).
fn shows_wip(app: &Tern, sheet: Sheet) -> bool {
	match sheet {
		Sheet::Changes => matches!(app.git.changes.shown, Some((_, View::Wip(_)))),
		Sheet::Block(id) => matches!(inspector::tree_view(app, id), Some(View::Wip(_))),
	}
}

/// Shows `origin`'s working tree, selected in its repository; returns the
/// sheet it shows in.
///
/// That is the inspector of a git block on the repository (the origin's,
/// else one drawn in the tab); without one, or while focus is in the
/// Changes tab showing the repository, the Changes tab.
pub fn show(app: &mut Tern, origin: &Origin) -> Sheet {
	let in_tab = has_focus(app) && app.git.changes.panel.root.as_ref() == Some(&origin.root);
	let block = origin
		.block
		.or_else(|| git::block_for(app, &origin.root))
		.filter(|_| !in_tab);
	if let Some(id) = block {
		app.render();
		Sheet::Block(id)
	} else {
		crate::view::files::show_tab(app, FilesTab::Changes);
		Sheet::Changes
	}
}

/// `c`: selects the working tree, shows it ([`show`]) and focuses the
/// commit summary.
pub fn focus_composer(app: &mut Tern, origin: &Origin) {
	app.session.repos.with(&origin.root, |repo, _| {
		if repo.sel != Selection::Wip {
			repo.select_wip();
		}
	});
	let sheet = show(app, origin);
	if let Sheet::Block(id) = sheet {
		app.session.focus(id);
		app.render();
	}
	let summary = sheet
		.panel(app)
		.and_then(|p| p.composer.as_ref())
		.map(composer::Refs::summary);
	if let Some(summary) = summary {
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

/// Asks before discarding the lines picked in git block `id`'s diff.
pub fn confirm_rows(app: &mut Tern, id: u64) {
	if crate::view::phone::on(app) {
		sheets::discard_rows(app, id);
	} else if let Some(origin) = Origin::block(app, id) {
		super::dialog::open(app, &origin, Form::DiscardRows);
	}
}

/// Asks before discarding the unstaged changes of `paths` in `origin`'s
/// repository.
pub fn confirm_discard(app: &mut Tern, origin: &Origin, paths: &[String]) {
	if crate::view::phone::on(app) {
		sheets::discard_files(app, origin, paths);
		return;
	}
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
		path::{Path, PathBuf},
		process::Command,
		time::{Duration, Instant},
	};

	use stencil_git::repo::RepoSession;
	use stencil_ui::{InputEvent, Key, Modifiers, ScrollBehavior, Ui};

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
		app.session.set_wake(stencil_thread::Wake::Noop);
		app.ui.set_viewport(1440.0, 900.0, 1.0);
		crate::view::files::show_tab(&mut app, FilesTab::Changes);
		settle(&mut app, |app| app.git.changes.panel.composer.is_some());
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
		let root = app
			.git
			.changes
			.panel
			.root
			.as_ref()
			.expect("the tab shows a repository");
		app.session.repos.get(root).expect("the repository is open")
	}

	fn input(app: &mut Tern, event: InputEvent) {
		Ui::handle_input(app, event);
	}

	fn summary_field(app: &Tern) -> NodeId {
		app.git
			.changes
			.panel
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
		let root = app.git.changes.panel.root.clone().expect("a repository");
		app.session
			.repos
			.with(&root, |r, _| r.composer.summary = String::from("stale"));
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
		let meta = Modifiers { primary: true, ..Modifiers::default() };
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

	/// A description without a summary keeps Commit off and the note says
	/// why; typing a summary turns Commit on and the note goes. A pasted
	/// line break in the summary becomes a space.
	#[test]
	fn commit_off_says_why() {
		let repo = TempRepo::new("why");
		let mut app = changes_app(&repo.0);
		let one = |app: &Tern, selector: &str| {
			let found = app.ui.query_all(selector).expect("selector");
			assert_eq!(found.len(), 1, "{selector}");
			found[0]
		};
		let (note, commit, body) =
			(one(&app, ".ki-cm-note"), one(&app, ".ki-commit"), one(&app, ".ki-desc"));
		assert!(!app.ui.has_class(note, "show"), "an empty form generates the message");

		app.ui.focus(body);
		input(&mut app, InputEvent::Text(String::from("Why it changed")));
		assert!(app.ui.has_class(note, "show"));
		assert_eq!(app.ui.text_content(note), "Add a summary to commit.");
		assert!(app.ui.attr(commit, "disabled").is_some());

		let field = summary_field(&app);
		app.ui.focus(field);
		input(&mut app, InputEvent::Paste(String::from("fix: one\nline")));
		assert_eq!(app.ui.input_value(field), "fix: one line");
		assert_eq!(shown_repo(&app).composer.summary, "fix: one line");
		assert!(!app.ui.has_class(note, "show"));
		assert!(app.ui.attr(commit, "disabled").is_none());
	}

	/// Staging from the focused Unstaged list rebuilds the tab with the
	/// list keeping the keys, and the tab stays where it was scrolled.
	#[test]
	fn staging_from_the_focused_list_keeps_the_scroll() {
		let repo = TempRepo::new("scroll");
		for i in 0..80 {
			std::fs::write(repo.0.join(format!("f{i:02}.txt")), "x\n").expect("write");
		}
		let mut app = changes_app(&repo.0);
		let staged = |app: &Tern| {
			shown_repo(app)
				.snap
				.working
				.files
				.iter()
				.filter(|f| f.staged.is_some())
				.count()
		};
		settle(&mut app, |app| shown_repo(app).snap.working.files.len() == 81);
		let scroll = app.git.changes.panel.lists.scroll;
		let list = app.ui.query_all(".ki-list").expect("selector")[0];
		app.ui.focus(list);
		Ui::dispatch_pending(&mut app);
		app.render();
		app.ui.scroll_to(scroll, 0.0, 600.0, ScrollBehavior::Instant);
		app.render();
		let before = app.ui.node(scroll).scroll[1];
		assert!(before > 500.0, "the tab scrolls: {before}");

		input(&mut app, InputEvent::KeyDown {
			key:      Key::Char('s'),
			mods:     Modifiers::default(),
			repeat:   false,
			physical: Default::default(),
		});
		settle(&mut app, |app| staged(app) == 2);
		assert_eq!(app.ui.node(scroll).scroll[1], before);
	}
}
