//! Shared commit presentation for graph rows, history, peek and inspector.

use stencil_git::model::{Commit, short};
use stencil_ui::{NodeId, Tag};

use super::avatar;
use crate::view::Tern;

/// Existing slots supplied by a commit row or card.
pub(super) struct Slots<'a> {
	/// Subject text element.
	pub subject:      NodeId,
	/// Optional abbreviated SHA element.
	pub sha:          Option<NodeId>,
	/// Author avatar container.
	pub avatar:       NodeId,
	/// Avatar styling.
	pub avatar_class: &'a str,
}

/// Fills a caller's slots while leaving its layout and interaction hooks
/// intact.
pub(super) fn fill(app: &mut Tern, commit: &Commit, slots: Slots<'_>) {
	app.ui.set_text(slots.subject, &commit.subject);
	if let Some(sha) = slots.sha {
		app.ui.set_text(sha, short(&commit.id));
	}
	author(app, slots.avatar, commit, slots.avatar_class);
}

/// Mounts the author disc in the caller's avatar slot.
pub(super) fn author(app: &mut Tern, parent: NodeId, commit: &Commit, class: &str) -> NodeId {
	avatar::mount(app, parent, &commit.author, &commit.email, class)
}

/// Mounts a styled text slot without changing the caller's surrounding layout.
pub(super) fn text(app: &mut Tern, parent: NodeId, tag: Tag, class: &str, value: &str) -> NodeId {
	let ui = &mut app.ui;
	let node = ui.create(tag);
	ui.add_class(node, class);
	ui.append_text(node, value);
	ui.append(parent, node);
	node
}

/// Mounts a commit subject in a caller-styled slot.
pub(super) fn subject(app: &mut Tern, parent: NodeId, commit: &Commit, class: &str) -> NodeId {
	text(app, parent, Tag::Span, class, &commit.subject)
}

/// Mounts the abbreviated commit ID in a caller-styled slot.
pub(super) fn sha(app: &mut Tern, parent: NodeId, commit: &Commit, class: &str) -> NodeId {
	text(app, parent, Tag::Span, class, short(&commit.id))
}
