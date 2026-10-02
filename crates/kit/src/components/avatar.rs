//! Initials avatars: presence (`.pav`), account (`.me`), workspace (`.ws-av`)
//! and meta (`.av`), and the coloring every mark shares ([`initials`],
//! [`avatar_background`]): people, repositories, dock marks.

use stencil_ui::{Component, NodeId, Tag, Ui, css::Property as P};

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
fn hue(key: &str) -> u32 {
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
	let h = hue(key);
	format!("linear-gradient(135deg,hsl({h} 70% 62%),hsl({} 68% 48%))", (h + 28) % 360)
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
			ui.style(root).text(P::Background, &bg);
		}
		if let Some(title) = self.title {
			ui.set_attr(root, "title", title);
		}
		ui.append_text(root, &self.initials);
		ui.append(parent, root);
		root
	}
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
