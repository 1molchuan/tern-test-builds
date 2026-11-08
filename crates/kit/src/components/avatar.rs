//! The coloring every initials mark shares ([`initials`],
//! [`avatar_background`]): people, repositories, provider marks.

use stencil_ui::{Component, IntoChild, NodeId, Tag, Ui, css::Property as P};

use super::{DotState, StatusDot};

/// The element and semantic role of an avatar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarKind {
	/// A named presence mark.
	#[default]
	Presence,
	/// An account button.
	Account,
	/// A decorative workspace mark.
	Workspace,
	/// A named disc whose class is supplied by the caller.
	Disc,
}

/// Optional size class for a mark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AvatarSize {
	/// The surrounding stylesheet determines the size.
	#[default]
	Inherit,
	/// Extra small.
	Xs,
	/// Small.
	Sm,
	/// Medium.
	Md,
	/// Large.
	Lg,
}

/// Presence shown by a mark's ring or status dot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Presence {
	/// No presence indicator.
	#[default]
	None,
	/// Idle status.
	Idle,
	/// Live status.
	Live,
	/// Completed status.
	Done,
}

/// An initials mark with caller-selected appearance and optional status.
#[derive(Clone, Debug, Default)]
pub struct Avatar {
	initials:   String,
	kind:       AvatarKind,
	background: Option<String>,
	presence:   Presence,
	title:      Option<String>,
	label:      Option<String>,
	class:      Option<String>,
	size:       AvatarSize,
}

impl Avatar {
	/// Creates a mark displaying `initials`.
	pub fn new(initials: impl Into<String>) -> Self {
		Self::default().initials(initials)
	}

	/// Sets the displayed initials.
	#[must_use]
	pub fn initials(mut self, initials: impl Into<String>) -> Self {
		self.initials = initials.into();
		self
	}

	/// Sets the element and semantics.
	#[must_use]
	pub const fn kind(mut self, kind: AvatarKind) -> Self {
		self.kind = kind;
		self
	}

	/// Sets an explicit CSS background.
	#[must_use]
	pub fn background(mut self, background: impl Into<String>) -> Self {
		self.background = Some(background.into());
		self
	}

	/// Uses the stable gradient for a person's or workspace's key.
	#[must_use]
	pub fn seed(self, key: &str) -> Self {
		self.background(avatar_background(key))
	}

	/// Sets presence: presence marks use their live ring, other marks use a dot.
	#[must_use]
	pub const fn presence(mut self, presence: Presence) -> Self {
		self.presence = presence;
		self
	}

	/// Sets the tooltip and accessible name.
	#[must_use]
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = Some(title.into());
		self
	}

	/// Sets the accessible name independently of the tooltip.
	#[must_use]
	pub fn label(mut self, label: impl Into<String>) -> Self {
		self.label = Some(label.into());
		self
	}

	/// Adds whitespace-separated caller stylesheet classes.
	#[must_use]
	pub fn class(mut self, class: impl Into<String>) -> Self {
		self.class = Some(class.into());
		self
	}

	/// Sets a size class.
	#[must_use]
	pub const fn size(mut self, size: AvatarSize) -> Self {
		self.size = size;
		self
	}

	/// Mounts a mark and lets the caller attach its picture source to the root.
	pub fn mount_with_picture<A: 'static>(
		self,
		ui: &mut Ui<A>,
		parent: NodeId,
		picture: impl FnOnce(&mut Ui<A>, NodeId),
	) -> NodeId {
		let root = Component::mount(self, ui, parent);
		picture(ui, root);
		root
	}

	/// Creates a decorative face slot in an existing avatar document.
	pub fn face<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
		let face = ui.create(Tag::Span);
		ui.add_class(face, class);
		ui.set_attr(face, "aria-hidden", "true");
		ui.append(parent, face);
		face
	}
}

impl<A: 'static> Component<A> for Avatar {
	type Handle = NodeId;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> NodeId {
		let (tag, class) = match self.kind {
			AvatarKind::Presence => (Tag::Span, "pav"),
			AvatarKind::Account => (Tag::Button, "me"),
			AvatarKind::Workspace => (Tag::Span, "ws-av"),
			AvatarKind::Disc => (Tag::Span, ""),
		};
		let root = ui.create(tag);
		if !class.is_empty() {
			ui.add_class(root, class);
		}
		if let Some(class) = self.class {
			for name in class.split_whitespace() {
				ui.add_class(root, name);
			}
		}
		let size = match self.size {
			AvatarSize::Inherit => None,
			AvatarSize::Xs => Some("s-xs"),
			AvatarSize::Sm => Some("s-sm"),
			AvatarSize::Md => Some("s-md"),
			AvatarSize::Lg => Some("s-lg"),
		};
		if let Some(size) = size {
			ui.add_class(root, size);
		}
		if self.kind == AvatarKind::Presence && self.presence == Presence::Live {
			ui.add_class(root, "live");
		}
		match self.kind {
			AvatarKind::Account => {
				ui.set_attr(root, "aria-label", self.label.unwrap_or_else(|| String::from("Account")));
			},
			AvatarKind::Workspace => ui.set_attr(root, "aria-hidden", "true"),
			AvatarKind::Presence => {
				ui.set_attr(root, "role", "img");
				ui.set_attr(
					root,
					"aria-label",
					self
						.label
						.or_else(|| self.title.clone())
						.unwrap_or_else(|| self.initials.clone()),
				);
			},
			AvatarKind::Disc => {
				if let Some(label) = self.label {
					ui.set_attr(root, "role", "img");
					ui.set_attr(root, "aria-label", label);
				}
			},
		}
		if let Some(bg) = self.background {
			ui.style(root).text(P::Background, &bg);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		ui.append_text(root, &self.initials);
		ui.append(parent, root);
		let dot = match (self.kind, self.presence) {
			(_, Presence::None) | (AvatarKind::Presence, Presence::Live) => None,
			(_, Presence::Idle) => Some(DotState::Idle),
			(_, Presence::Live) => Some(DotState::Live),
			(_, Presence::Done) => Some(DotState::Done),
		};
		if let Some(dot) = dot {
			Component::mount(StatusDot::new(dot), ui, root);
		}
		root
	}
}

impl<A: 'static> IntoChild<A> for Avatar {
	fn mount_child(self, ui: &mut Ui<A>, parent: NodeId) {
		Component::mount(self, ui, parent);
	}
}

/// Up to two uppercase initials of a name (`Grace Hopper` → `GH`,
/// `example-rs` → `ER`, `x` → `X`, empty → `?`).
pub fn initials(name: &str) -> String {
	let words: Vec<&str> = name
		.split(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.' | '/'))
		.filter(|w| !w.is_empty())
		.collect();
	let first = |w: &str| {
		w.chars()
			.next()
			.map(|c| c.to_uppercase().collect::<String>())
	};
	match words.as_slice() {
		[] => String::from("?"),
		[one] => one.chars().take(2).collect::<String>().to_uppercase(),
		[a, .., b] => first(a).unwrap_or_default() + &first(b).unwrap_or_default(),
	}
}

/// A stable hue (`0..360`) for `key` (FNV-1a).
pub fn avatar_hue(key: &str) -> u32 {
	let hash = key
		.bytes()
		.fold(2_166_136_261_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(16_777_619));
	hash % 360
}

/// The mark gradient for `key` (a person's email, a repository's name).
///
/// Two close hues, like the page's `.pav` people; the same key always gets
/// the same colors, so a repository looks alike in the dock, the topbar and
/// the welcome list.
pub fn avatar_background(key: &str) -> String {
	let h = avatar_hue(key);
	format!("linear-gradient(135deg,hsl({h} 70% 62%),hsl({} 68% 48%))", (h + 28) % 360)
}

#[cfg(test)]
mod tests {
	use super::initials;

	#[test]
	fn initials_take_first_and_last_words() {
		assert_eq!(initials("Grace Brewster Hopper"), "GH");
		assert_eq!(initials("example-rs"), "ER");
		assert_eq!(initials("ada"), "AD");
		assert_eq!(initials(""), "?");
	}
}
