//! Initials avatars: presence (`.pav`), account (`.me`), workspace (`.ws-av`)
//! and meta (`.av`).

use stencil_ui::{Component, NodeId, Tag, Ui};

/// Which avatar flavor (and so which element and class) to mount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarKind {
	/// Topbar presence: `<span class="pav [live]" role="img" aria-label="…">`,
	/// named by its title, else its initials.
	#[default]
	Presence,
	/// The account button: `<button class="me" aria-label="Account">`.
	Account,
	/// Workspace mark: `<span class="ws-av" aria-hidden="true">`, decoration
	/// beside the workspace name.
	Workspace,
	/// Row metadata: `<span class="av" role="img" aria-label="…">`, named like
	/// [`AvatarKind::Presence`].
	Meta,
}

/// An initials avatar.
#[derive(Clone, Debug, Default)]
pub struct Avatar {
	/// Initials shown inside.
	initials:   String,
	/// Flavor.
	kind:       AvatarKind,
	/// Inline `background` (CSS color or gradient).
	background: Option<String>,
	/// Presence ring (`.live`).
	live:       bool,
	/// Tooltip.
	title:      Option<String>,
}

impl Avatar {
	/// Sets the initials.
	#[must_use]
	pub fn initials(mut self, initials: impl Into<String>) -> Self {
		self.initials = initials.into();
		self
	}

	/// Sets the flavor.
	#[must_use]
	pub const fn kind(mut self, kind: AvatarKind) -> Self {
		self.kind = kind;
		self
	}

	/// Sets the inline background.
	#[must_use]
	pub fn background(mut self, background: impl Into<String>) -> Self {
		self.background = Some(background.into());
		self
	}

	/// Marks the person as live (presence ring).
	#[must_use]
	pub const fn live(mut self, live: bool) -> Self {
		self.live = live;
		self
	}

	/// Sets the tooltip.
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}
}

impl<A: 'static> Component<A> for Avatar {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let (tag, class) = match self.kind {
			AvatarKind::Presence => (Tag::Span, "pav"),
			AvatarKind::Account => (Tag::Button, "me"),
			AvatarKind::Workspace => (Tag::Span, "ws-av"),
			AvatarKind::Meta => (Tag::Span, "av"),
		};
		let root = ui.create(tag);
		ui.add_class(root, class);
		if self.live {
			ui.add_class(root, "live");
		}
		match self.kind {
			AvatarKind::Account => ui.set_attr(root, "aria-label", "Account"),
			AvatarKind::Workspace => ui.set_attr(root, "aria-hidden", "true"),
			AvatarKind::Presence | AvatarKind::Meta => {
				ui.set_attr(root, "role", "img");
				let name = self.title.clone().unwrap_or_else(|| self.initials.clone());
				ui.set_attr(root, "aria-label", name);
			},
		}
		if let Some(bg) = self.background {
			ui.set_style_prop(root, "background", &bg);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		ui.append_text(root, &self.initials);
		ui.append(parent, root);
		root
	}
}
