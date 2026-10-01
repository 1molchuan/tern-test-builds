//! The inspector sheet: what the graph selection is about.
//!
//! One commit ([`detail`]: message, people, parents, conflicts, the AI
//! panel and its files; stash entries add apply / pop / drop), a range of
//! commits (the commits and their combined files), or the working tree
//! ([`wip`]: unstaged and staged lists with the [`composer`] under them).
//! File lists ([`files`]) are virtualized, flat or as a folder tree.
//!
//! Like the other views it keeps what it last rendered: the frame (header
//! and body) rebuilds only when its model changes, list rows only when
//! their window, marks or items change, and the composer's fields only when
//! the session's composer stamp moves, so a render never overwrites what
//! the user is typing.

mod composer;
mod detail;
mod files;
mod wip;

use std::{fmt, rc::Rc};

use rustc_hash::FxHashSet;
use stencil_icons::Icon;
use stencil_ui::{NodeId, ScrollBehavior, ui};

use super::Kraken;
use crate::session::repo::Selection;

/// The mounted inspector.
#[derive(Default)]
pub struct Inspector {
	/// `.ki-head`: eyebrow and actions.
	head:       NodeId,
	/// `.ki-scroll`: the scrolling body.
	scroll:     NodeId,
	/// `.ki-foot`: the composer host.
	foot:       NodeId,
	/// What the frame last showed (`None`: nothing mounted).
	shown:      Option<Frame>,
	/// The frame's file lists.
	lists:      Vec<files::List>,
	/// Collapsed folder keys (list prefix + folder path).
	closed:     FxHashSet<String>,
	/// The commit message box.
	msg:        detail::MessageBox,
	/// The mounted composer (working tree only).
	composer:   Option<composer::Refs>,
	/// The AI staging banner's progress line, while it runs.
	stage_line: Option<NodeId>,
	/// The progress text it shows.
	stage_text: String,
}

/// An `Rc` compared by identity: a new background result is a new frame.
#[derive(Clone)]
struct Same<T>(Rc<T>);

impl<T> PartialEq for Same<T> {
	fn eq(&self, other: &Self) -> bool {
		Rc::ptr_eq(&self.0, &other.0)
	}
}

impl<T> fmt::Debug for Same<T> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		write!(f, "Same({:p})", Rc::as_ptr(&self.0))
	}
}

/// What the header and body show.
#[derive(Clone, Debug, PartialEq)]
enum Frame {
	/// One commit or stash entry.
	Commit(Box<detail::CommitFrame>),
	/// Several commits.
	Range(detail::RangeFrame),
	/// The working tree.
	Wip(wip::WipFrame),
}

impl Frame {
	/// Identity of the thing shown: a change of subject resets the scroll
	/// and replays the enter animation.
	fn subject(&self) -> String {
		match self {
			Self::Commit(c) => format!("c:{}", c.id),
			Self::Range(r) => format!("r:{}", r.ids.join(",")),
			Self::Wip(_) => String::from("w"),
		}
	}
}

/// Mounts the inspector's header, body and footer.
pub fn mount(app: &mut Kraken) {
	let host = app.regions.inspector;
	let r = ui!(&mut app.ui, host =>
		<div class="ki">
			<div ref=head class="ki-head"/>
			<div ref=scroll class="ki-scroll" on:scroll={|app: &mut Kraken, _| files::refill(app)}/>
			<div ref=foot class="ki-foot"/>
		</div>
	);
	app.inspector.head = r.head;
	app.inspector.scroll = r.scroll;
	app.inspector.foot = r.foot;
	let _ = r.root;
}

/// Syncs the inspector with the session.
pub fn sync(app: &mut Kraken) {
	let next = frame(app);
	if next != app.inspector.shown {
		let moved =
			next.as_ref().map(Frame::subject) != app.inspector.shown.as_ref().map(Frame::subject);
		rebuild(app, next.as_ref(), moved);
		app.inspector.shown = next;
	}
	composer::sync(app);
	wip::sync_progress(app);
	detail::sync_message(app);
	files::refill(app);
}

/// The frame the session selects now.
fn frame(app: &Kraken) -> Option<Frame> {
	let repo = app.session.repo()?;
	let tree = app.session.settings.path_tree;
	match &repo.sel {
		Selection::None => None,
		Selection::Wip => Some(Frame::Wip(wip::frame(repo, tree))),
		Selection::Commits { ids, .. } if ids.len() == 1 => {
			Some(Frame::Commit(Box::new(detail::frame(repo, &ids[0], tree))))
		},
		Selection::Commits { ids, .. } => Some(Frame::Range(detail::range_frame(repo, ids, tree))),
	}
}

/// Rebuilds the header and body for `frame`; `moved` (a new subject)
/// scrolls to the top and animates the body in.
fn rebuild(app: &mut Kraken, frame: Option<&Frame>, moved: bool) {
	let (head, scroll) = (app.inspector.head, app.inspector.scroll);
	app.ui.clear_children(head);
	app.ui.clear_children(scroll);
	app.inspector.lists.clear();
	app.inspector.stage_line = None;
	app.inspector.msg.unmount();
	app.ui.toggle_class(scroll, "enter", moved);
	if moved {
		app.ui.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	match frame {
		None => {},
		Some(Frame::Commit(c)) => detail::mount(app, c),
		Some(Frame::Range(r)) => detail::mount_range(app, r),
		Some(Frame::Wip(w)) => wip::mount(app, w),
	}
}

/// `c`: shows the working tree and focuses the commit summary.
pub fn focus_composer(app: &mut Kraken) {
	app.session.with_repo(|repo, _| {
		if repo.sel != Selection::Wip {
			repo.select_wip();
		}
	});
	app.render();
	if let Some(r) = &app.inspector.composer {
		let summary = r.summary();
		app.ui.focus(summary);
	}
}

/// Asks before discarding the unstaged changes of `paths`.
pub fn confirm_discard(app: &mut Kraken, paths: &[String]) {
	files::confirm_discard(app, paths);
}

/// Mounts the header: `icon` and the eyebrow `label` with its mono `tag`,
/// an actions group (returned, for the caller's buttons) and the close
/// button.
fn mount_head(app: &mut Kraken, icon: Icon, label: &str, tag: &str) -> NodeId {
	let head = app.inspector.head;
	let ui = &mut app.ui;
	ui!(ui, head =>
		<div class="ki-eyebrow">
			{icon}
			<span class="lbl">{label.to_owned()}</span>
			if !tag.is_empty() { <span class="tag">{tag.to_owned()}</span> }
		</div>
	);
	let acts = ui!(ui, head => <div class="ki-hacts"/>).root;
	ui!(ui, head =>
		<button class="icon-btn ki-close" title="Close  Esc" aria-label="Close inspector"
			on:click={|app: &mut Kraken, _| {
				app.session.with_repo(|repo, _| repo.clear_selection());
				app.render();
			}}><i:x/></button>
	);
	acts
}

#[cfg(test)]
mod tests {
	use std::{
		path::{Path, PathBuf},
		process::Command,
		time::{Duration, Instant},
	};

	use stencil_ui::{InputEvent, Key, Modifiers, Ui};

	use super::*;
	use crate::{
		session::{Session, Waker, repo::RepoSession},
		settings::Settings,
	};

	/// A throwaway repository: one commit, then `staged.txt` staged.
	struct TempRepo(PathBuf);

	impl TempRepo {
		fn new(name: &str) -> Self {
			let dir = std::env::temp_dir().join(format!("ki-inspector-{name}-{}", std::process::id()));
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

	/// A headless app over `root` (no snapshot cache) with the working
	/// tree selected once loaded.
	fn wip_app(root: &Path) -> Kraken {
		let waker = Waker::default();
		let mut session = Session::new(Settings::default(), waker.clone(), None, true);
		let repo = RepoSession::open(root.to_path_buf(), session.git_config(), None, &waker);
		session.tabs[session.active].repo = Some(repo);
		let mut app = Kraken::new(session);
		app.ui.set_viewport(1440.0, 900.0, 1.0);
		settle(&mut app, |app| app.session.repo().is_some_and(|r| r.ready));
		app.session.with_repo(|repo, _| repo.select_wip());
		app.render();
		app
	}

	/// Polls background results until `done` holds.
	fn settle(app: &mut Kraken, done: impl Fn(&Kraken) -> bool) {
		let start = Instant::now();
		while !done(app) {
			assert!(start.elapsed() < Duration::from_secs(20), "timed out waiting for the worker");
			std::thread::sleep(Duration::from_millis(10));
			app.poll();
		}
	}

	fn input(app: &mut Kraken, event: InputEvent) {
		Ui::handle_input(app, |app| &mut app.ui, event);
	}

	fn summary_field(app: &Kraken) -> NodeId {
		app.inspector
			.composer
			.as_ref()
			.expect("the working tree mounts the composer")
			.summary()
	}

	#[test]
	fn renders_rewrite_the_fields_only_when_the_stamp_moves() {
		let repo = TempRepo::new("stamp");
		let mut app = wip_app(&repo.0);
		let field = summary_field(&app);
		app.ui.focus(field);
		input(&mut app, InputEvent::Text(String::from("fix: typed")));
		assert_eq!(app.session.repo().unwrap().composer.summary, "fix: typed");

		// The session value moving without a stamp change (a render racing
		// the user's typing) leaves the field alone.
		app.session.repo_mut().unwrap().composer.summary = String::from("stale");
		app.render();
		app.render();
		assert_eq!(app.ui.input_value(field), "fix: typed");

		// Prefill / AI / clearing bump the stamp: the field follows.
		let composer = &mut app.session.repo_mut().unwrap().composer;
		composer.summary = String::from("prefilled");
		composer.stamp += 1;
		app.render();
		assert_eq!(app.ui.input_value(field), "prefilled");
	}

	#[test]
	fn cmd_enter_commits_the_staged_files_and_clears_the_composer() {
		let repo = TempRepo::new("commit");
		let mut app = wip_app(&repo.0);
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
			app.session
				.repo()
				.is_some_and(|r| r.composer.summary.is_empty() && r.running.is_empty())
		});
		app.render();
		assert_eq!(app.ui.input_value(field), "");
		assert_eq!(repo.git(&["log", "-1", "--format=%s"]).trim(), "add staged file");
		assert_eq!(repo.git(&["status", "--porcelain"]).trim(), "");
	}
}
