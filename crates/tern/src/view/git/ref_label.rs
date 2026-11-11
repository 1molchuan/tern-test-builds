//! Shared presentation of git ref labels.

use stencil_git::model::{RefKind, RefLabel};
use stencil_tern_icons::Icon;
use stencil_ui::{NodeId, ui};

use crate::view::Tern;

/// Ref identity needed to choose an icon.
pub(super) struct Identity {
	/// Ref kind.
	pub kind:     RefKind,
	/// Whether the branch is local.
	pub local:    bool,
	/// Whether it is checked out.
	pub head:     bool,
	/// Whether a [`RefKind::Worktree`] is an ovnfs checkout.
	pub checkout: bool,
}

/// Icon for a ref kind, accounting for the checked-out branch.
pub(super) const fn icon(identity: Identity) -> Icon {
	match identity.kind {
		RefKind::Branch if identity.local && identity.head => Icon::Check,
		RefKind::Branch if identity.local => Icon::Branch,
		RefKind::Branch => Icon::Globe,
		RefKind::Tag => Icon::Tag,
		RefKind::Worktree if identity.checkout => CHECKOUT,
		RefKind::Worktree => Icon::Layers,
		RefKind::Head => Icon::Commit,
	}
}

/// The icon of an ovnfs checkout: a copy laid over the folder.
pub(super) const CHECKOUT: Icon = Icon::Cards;

/// Context-specific spelling and classes for a ref label.
pub(super) enum Style {
	/// Peek card styling and full names.
	Peek,
	/// Inspector styling and names.
	Inspector,
}

/// Mounts a ref with the DOM and spelling used by its view.
pub(super) fn mount(app: &mut Tern, parent: NodeId, label: &RefLabel, style: Style) {
	let (class, kind_class, text, icon) = match style {
		Style::Peek => {
			let class = match label.kind {
				RefKind::Branch if label.local => "br",
				RefKind::Branch => "rm",
				RefKind::Tag => "tg",
				RefKind::Worktree => "wt",
				RefKind::Head => "hd",
			};
			let text = match (label.kind, label.local, label.remotes.as_slice()) {
				(RefKind::Branch, false, [remote, ..]) => format!("{remote}/{}", label.name),
				(RefKind::Branch, true, remotes) if !remotes.is_empty() => {
					format!("{} · {}", label.name, remotes.join(", "))
				},
				(RefKind::Head, ..) => String::from("HEAD"),
				_ => label.name.clone(),
			};
			let icon = icon(Identity {
				kind:     label.kind,
				local:    label.local,
				head:     label.head,
				checkout: label.checkout,
			});
			("kpk-ref", class, text, icon)
		},
		Style::Inspector => {
			let class = match label.kind {
				RefKind::Branch if label.head => "head",
				RefKind::Branch if label.local => "branch",
				RefKind::Branch => "remote",
				RefKind::Tag => "tag",
				RefKind::Worktree => "worktree",
				RefKind::Head => "head",
			};
			let text = match (label.kind, label.local, label.remotes.as_slice()) {
				(RefKind::Branch, true, [_, ..]) => {
					format!("{} · {}", label.name, label.remotes.join(", "))
				},
				_ => label.name.clone(),
			};
			// The inspector marks any head branch, including a remote, with a
			// check.
			let icon = icon(Identity {
				kind:     label.kind,
				local:    label.local || label.head,
				head:     label.head,
				checkout: label.checkout,
			});
			("ki-ref", class, text, icon)
		},
	};
	let label_class = match style {
		Style::Peek => LabelClass::Named,
		Style::Inspector => LabelClass::Plain,
	};
	let chip = mount_base(app, parent, class, icon, &text, label_class);
	app.ui.add_class(chip, kind_class);
}

/// The view's label span styling.
pub(super) enum LabelClass {
	/// A `.nm` label span.
	Named,
	/// An unclassed label span.
	Plain,
}

/// Mounts the shared icon and label structure; callers can add badges and
/// handlers.
pub(super) fn mount_base(
	app: &mut Tern,
	parent: NodeId,
	class: &str,
	icon: Icon,
	text: &str,
	label_class: LabelClass,
) -> NodeId {
	let ui = &mut app.ui;
	match label_class {
		LabelClass::Named => {
			ui!(ui, parent => <span class={class}>{icon}<span class="nm">{text.to_owned()}</span></span>).root
		},
		LabelClass::Plain => {
			ui!(ui, parent => <span class={class}>{icon}<span>{text.to_owned()}</span></span>).root
		},
	}
}
