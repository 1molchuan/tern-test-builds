//! A git block's inspector sheet: what the graph selection is about.
//!
//! One commit ([`detail`]: message, people, parents, conflicts, the AI
//! panel and its files; stash entries add apply / pop / drop), a range of
//! commits (the commits and their combined files), or a working tree (the
//! block's own, a linked worktree's or an ovnfs checkout's: staging and the
//! commit composer, [`super::changes`]). File lists are
//! [`super::changes::files`]'
//! (virtualized, flat or as a folder tree).
//!
//! Like the other views it keeps what it last rendered: the frame (header
//! and body) rebuilds only when its model changes and list rows only when
//! their window, marks or items change.

mod detail;

use std::{fmt, rc::Rc};

use stencil_git::{model::WorktreeKind, repo::Selection, repos::Place};
use stencil_kit::Chip;
use stencil_tern_icons::Icon;
use stencil_ui::{Component, NodeId, ScrollBehavior, Ui, ui};

use super::{
	changes::{
		self, Panel, View,
		files::{self, Sheet},
	},
	ref_label,
};
use crate::view::{Tern, git};

/// A git block's mounted inspector.
#[derive(Default)]
pub struct Inspector {
	/// `.ki`: `.ki-wip` while it shows a working tree.
	sheet: NodeId,
	/// What the frame last showed (`None`: nothing mounted).
	shown: Option<Frame>,
	/// Its header, lists and (for a working tree) composer; the repository
	/// is the one the frame shows.
	pub(in crate::view::git) panel: Panel,
	/// The commit message box.
	msg: detail::MessageBox,
	/// The phone's action pill at the page's foot (a commit's or stash's).
	pill: Option<NodeId>,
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
	/// A working tree.
	Tree(Box<Tree>),
}

impl Frame {
	/// Identity of the thing shown: a change of subject resets the scroll
	/// and replays the enter animation.
	fn subject(&self) -> String {
		match self {
			Self::Commit(c) => format!("c:{}", c.id),
			Self::Range(r) => format!("r:{}", r.ids.join(",")),
			Self::Tree(t) => format!("w:{}:{}", t.root.host, t.root.root.display()),
		}
	}
}

/// A working tree the inspector shows.
#[derive(Clone, Debug, PartialEq)]
struct Tree {
	/// Its repository.
	root:   Place,
	/// The name and kind of a linked worktree or an ovnfs checkout (`None`:
	/// the block's own working tree).
	linked: Option<(String, WorktreeKind)>,
	/// The branch checked out there, once read.
	branch: Option<String>,
	/// What shows of it.
	view:   View,
}

/// Mounts block `id`'s inspector header, body and footer.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(host) = git::view(app, id).map(|v| v.regions.inspector) else {
		return;
	};
	let r = ui!(&mut app.ui, host =>
		<div class="ki">
			<div ref=head class="ki-head"/>
			<div ref=scroll class="ki-scroll"/>
			<div ref=foot class="ki-foot"/>
		</div>
	);
	if let Some(view) = git::view_mut(app, id) {
		let inspector = &mut view.inspector;
		inspector.sheet = r.root;
		inspector.panel.head = r.head;
		inspector.panel.lists.scroll = r.scroll;
		inspector.panel.foot = r.foot;
	}
}

/// Syncs block `id`'s inspector with its repository.
pub fn sync(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("git_inspector_sync", id).entered();
	let next = frame(app, id);
	let root = match &next {
		Some(Frame::Tree(t)) => Some(t.root.clone()),
		_ => git::root(app, id),
	};
	let Some(view) = git::view_mut(app, id) else {
		return;
	};
	view.inspector.panel.root = root;
	if next != view.inspector.shown {
		let subject = |f: &Option<Frame>| f.as_ref().map(Frame::subject);
		let moved = subject(&next) != subject(&view.inspector.shown);
		rebuild(app, id, next.as_ref(), moved);
		if let Some(view) = git::view_mut(app, id) {
			view.inspector.shown = next;
		}
	}
	let sheet = Sheet::Block(id);
	changes::sync_sheet(app, sheet);
	detail::sync_message(app, id);
	files::refill(app, sheet);
}

/// The frame block `id`'s selection shows now (opening a linked
/// worktree's repository to show its working tree).
fn frame(app: &mut Tern, id: u64) -> Option<Frame> {
	let own = git::root(app, id)?;
	let repo = app.session.repos.get(&own)?;
	let tree = app.session.settings.git.path_tree;
	let linked = match &repo.sel {
		Selection::None => return None,
		Selection::Commits { ids, .. } if ids.len() == 1 => {
			return Some(Frame::Commit(Box::new(detail::frame(repo, &ids[0], tree))));
		},
		Selection::Commits { ids, .. } => {
			return Some(Frame::Range(detail::range_frame(repo, ids, tree)));
		},
		Selection::Wip => None,
		Selection::Worktree(path) => {
			let named = repo
				.snap
				.worktrees
				.iter()
				.find(|w| w.path == *path)
				.map_or_else(
					|| (path.display().to_string(), WorktreeKind::Linked),
					|w| (w.name.clone(), w.kind),
				);
			Some((path.clone(), named))
		},
	};
	let (dir, linked) = match linked {
		Some((path, named)) => (Place::new(own.host, path), Some(named)),
		None => (own, None),
	};
	let (root, view) = changes::follow(app, dir);
	// Until the repository is read its snapshot is a placeholder (`HEAD`
	// on `main`) or the cache's.
	let branch = app
		.session
		.repos
		.get(&root)
		.filter(|r| r.ready)
		.and_then(|r| r.snap.head.branch())
		.map(str::to_owned);
	Some(Frame::Tree(Box::new(Tree { root, linked, branch, view })))
}

/// What block `id`'s inspector shows of a working tree, while it shows
/// one.
pub(in crate::view::git) fn tree_view(app: &Tern, id: u64) -> Option<&View> {
	match &git::view(app, id)?.inspector.shown {
		Some(Frame::Tree(t)) => Some(&t.view),
		_ => None,
	}
}

/// Rebuilds block `id`'s header and body for `frame`; `moved` (a new
/// subject) scrolls to the top and animates the body in, else the body
/// stays where it was scrolled.
fn rebuild(app: &mut Tern, id: u64, frame: Option<&Frame>, moved: bool) {
	let _span = tracing::trace_span!("git_inspector_rebuild", id).entered();
	let Some(region) = git::view(app, id).map(|v| v.regions.inspector) else {
		return;
	};
	let had_focus = holds(&app.ui, region);
	let kept = if moved {
		None
	} else {
		git::keep(&mut app.ui, region)
	};
	if moved {
		changes::composer::unmount(app, Sheet::Block(id));
	}
	let Some(view) = git::view_mut(app, id) else {
		return;
	};
	let inspector = &mut view.inspector;
	let (sheet, head, scroll) =
		(inspector.sheet, inspector.panel.head, inspector.panel.lists.scroll);
	inspector.panel.clear();
	inspector.msg.unmount();
	let pill = inspector.pill.take();
	if let Some(pill) = pill {
		app.ui.remove(pill);
	}
	let phone = crate::view::phone::on(app);
	let [left, top] = if moved {
		[0.0; 2]
	} else {
		app.ui.node(scroll).scroll
	};
	app.ui.toggle_class(sheet, "gp-ki", phone);
	app.ui.clear_children(head);
	app.ui.clear_children(scroll);
	app.ui.toggle_class(scroll, "enter", moved);
	app.ui
		.toggle_class(sheet, "ki-wip", matches!(frame, Some(Frame::Tree(_))));
	match frame {
		None => {},
		Some(Frame::Commit(c)) if phone => detail::mount_phone(app, id, c),
		Some(Frame::Commit(c)) => detail::mount(app, id, c),
		Some(Frame::Range(r)) => detail::mount_range(app, id, r),
		Some(Frame::Tree(t)) => {
			let (icon, label) = match &t.linked {
				Some((name, WorktreeKind::Linked)) => (Icon::Layers, name.as_str()),
				Some((name, WorktreeKind::Checkout)) => (ref_label::CHECKOUT, name.as_str()),
				None => (Icon::Diff, "Working tree"),
			};
			let tag = t.branch.as_deref().unwrap_or_default();
			let acts = mount_head(app, id, icon, label, tag);
			changes::mount_view(app, Sheet::Block(id), acts, &t.root, &t.view);
		},
	}
	// Mounting lays out the half-built body (a list measures its zoom),
	// clamping its offset.
	app.ui.scroll_to(scroll, left, top, ScrollBehavior::Instant);
	// Focus was on a part that is gone: the same control of the same
	// subject's new frame takes it, else the new frame's files, else
	// (nothing selected) the graph.
	git::refocus(&mut app.ui, region, kept);
	if had_focus && !holds(&app.ui, region) && !focus(app, id) {
		git::graph::focus(app, id);
	}
}

/// Whether keyboard focus is in `region`.
fn holds(ui: &Ui<Tern>, region: NodeId) -> bool {
	ui.focused()
		.is_some_and(|f| ui.contains(f) && ui.ancestors(f).any(|a| a == region))
}

/// Moves keyboard focus into block `id`'s inspector: its first file list,
/// else its first control. False when it shows nothing to focus.
pub fn focus(app: &mut Tern, id: u64) -> bool {
	let Some(region) = git::view(app, id).map(|v| v.regions.inspector) else {
		return false;
	};
	let targets = stencil_kit::focus::focusables(&mut app.ui, region);
	let list = targets
		.iter()
		.copied()
		.find(|&n| app.ui.has_class(n, "ki-list"));
	match list.or_else(|| targets.first().copied()) {
		Some(node) => {
			stencil_kit::focus::focus(&mut app.ui, node);
			true
		},
		None => false,
	}
}

/// Mounts an eyebrow into `head`: `icon` and the `label` with its mono
/// `tag`, then an actions group (returned, for the caller's buttons). The
/// Changes tab's header is one too.
pub fn eyebrow(ui: &mut Ui<Tern>, head: NodeId, icon: Icon, label: &str, tag: &str) -> NodeId {
	let eyebrow = ui!(ui, head =>
		<div class="ki-eyebrow">
			{icon}
			<span class="lbl">{label.to_owned()}</span>
		</div>
	)
	.root;
	if !tag.is_empty() {
		Chip::default().label(tag).class("tag").mount(ui, eyebrow);
	}
	ui!(ui, head => <div class="ki-hacts"/>).root
}

/// Mounts block `id`'s header: the eyebrow, an actions group (returned,
/// for the caller's buttons) and the close button.
fn mount_head(app: &mut Tern, id: u64, icon: Icon, label: &str, tag: &str) -> NodeId {
	let Some(head) = git::view(app, id).map(|v| v.inspector.panel.head) else {
		return NodeId::default();
	};
	let ui = &mut app.ui;
	let acts = eyebrow(ui, head, icon, label, tag);
	ui!(ui, head =>
		<button class="icon-btn ki-close" title="Close  Esc" aria-label="Close inspector"
			on:click={move |app: &mut Tern, _| {
				git::with_repo(app, id, |repo, _| repo.clear_selection());
				app.render();
			}}><i:x/></button>
	);
	acts
}
