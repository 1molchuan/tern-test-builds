//! A git block's inspector sheet: what the graph selection is about.
//!
//! One commit ([`detail`]: message, people, parents, conflicts, the AI
//! panel and its files; stash entries add apply / pop / drop) or a range
//! of commits (the commits and their combined files). The working tree is
//! not here: its row shows the Files pane's Changes tab
//! ([`super::changes`]). File lists are [`super::changes::files`]'
//! (virtualized, flat or as a folder tree).
//!
//! Like the other views it keeps what it last rendered: the frame (header
//! and body) rebuilds only when its model changes and list rows only when
//! their window, marks or items change.

mod detail;

use std::{fmt, rc::Rc};

use stencil_git::repo::Selection;
use stencil_icons::Icon;
use stencil_ui::{NodeId, ScrollBehavior, Ui, ui};

use super::changes::files::{self, Lists, Sheet};
use crate::view::{Tern, git};

/// A git block's mounted inspector.
#[derive(Default)]
pub struct Inspector {
	/// `.ki-head`: eyebrow and actions.
	head: NodeId,
	/// What the frame last showed (`None`: nothing mounted).
	shown: Option<Frame>,
	/// The frame's file lists (and the `.ki-scroll` they are in).
	pub(in crate::view::git) lists: Lists,
	/// The commit message box.
	msg: detail::MessageBox,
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
}

impl Frame {
	/// Identity of the thing shown: a change of subject resets the scroll
	/// and replays the enter animation.
	fn subject(&self) -> String {
		match self {
			Self::Commit(c) => format!("c:{}", c.id),
			Self::Range(r) => format!("r:{}", r.ids.join(",")),
		}
	}
}

/// Mounts block `id`'s inspector header and body.
pub fn mount(app: &mut Tern, id: u64) {
	let Some(host) = git::view(app, id).map(|v| v.regions.inspector) else {
		return;
	};
	let r = ui!(&mut app.ui, host =>
		<div class="ki">
			<div ref=head class="ki-head"/>
			<div ref=scroll class="ki-scroll" on:scroll={move |app: &mut Tern, _| files::refill(app, Sheet::Block(id))}/>
		</div>
	);
	if let Some(view) = git::view_mut(app, id) {
		view.inspector.head = r.head;
		view.inspector.lists.scroll = r.scroll;
	}
	let _ = r.root;
}

/// Syncs block `id`'s inspector with its repository.
pub fn sync(app: &mut Tern, id: u64) {
	let _span = tracing::trace_span!("git_inspector_sync", id).entered();
	let next = frame(app, id);
	let Some(shown) = git::view(app, id).map(|v| &v.inspector.shown) else {
		return;
	};
	if next != *shown {
		let moved = next.as_ref().map(Frame::subject) != shown.as_ref().map(Frame::subject);
		rebuild(app, id, next.as_ref(), moved);
		if let Some(view) = git::view_mut(app, id) {
			view.inspector.shown = next;
		}
	}
	detail::sync_message(app, id);
	files::refill(app, Sheet::Block(id));
}

/// The frame block `id`'s selection shows now.
fn frame(app: &Tern, id: u64) -> Option<Frame> {
	let repo = git::repo(app, id)?;
	let tree = app.session.settings.git.path_tree;
	match &repo.sel {
		Selection::None | Selection::Wip => None,
		Selection::Commits { ids, .. } if ids.len() == 1 => {
			Some(Frame::Commit(Box::new(detail::frame(repo, &ids[0], tree))))
		},
		Selection::Commits { ids, .. } => Some(Frame::Range(detail::range_frame(repo, ids, tree))),
	}
}

/// Rebuilds block `id`'s header and body for `frame`; `moved` (a new
/// subject) scrolls to the top and animates the body in.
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
	let Some(view) = git::view_mut(app, id) else {
		return;
	};
	let inspector = &mut view.inspector;
	let (head, scroll) = (inspector.head, inspector.lists.scroll);
	inspector.lists.clear();
	inspector.msg.unmount();
	app.ui.clear_children(head);
	app.ui.clear_children(scroll);
	app.ui.toggle_class(scroll, "enter", moved);
	if moved {
		app.ui.scroll_to(scroll, 0.0, 0.0, ScrollBehavior::Instant);
	}
	match frame {
		None => {},
		Some(Frame::Commit(c)) => detail::mount(app, id, c),
		Some(Frame::Range(r)) => detail::mount_range(app, id, r),
	}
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
	ui!(ui, head =>
		<div class="ki-eyebrow">
			{icon}
			<span class="lbl">{label.to_owned()}</span>
			if !tag.is_empty() { <span class="tag">{tag.to_owned()}</span> }
		</div>
	);
	ui!(ui, head => <div class="ki-hacts"/>).root
}

/// Mounts block `id`'s header: the eyebrow, an actions group (returned,
/// for the caller's buttons) and the close button.
fn mount_head(app: &mut Tern, id: u64, icon: Icon, label: &str, tag: &str) -> NodeId {
	let Some(head) = git::view(app, id).map(|v| v.inspector.head) else {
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
