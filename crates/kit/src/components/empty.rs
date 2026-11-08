//! Empty, loading and error states with an action slot.

use std::marker::PhantomData;

use stencil_icons::{AnyIcon, IconSet};
use stencil_ui::{
	Component, Handle, NodeId, Tag, Ui,
	css::{Length, Property as P},
};

/// The size and layout of an empty state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmptySize {
	/// A centered state for a pane.
	#[default]
	Center,
	/// A compact inline message.
	Inline,
}

/// The kind of state announced to assistive technology.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EmptyKind {
	/// Nothing is available yet.
	#[default]
	Empty,
	/// Content is being loaded.
	Loading,
	/// Content could not be loaded.
	Error,
	/// A decorative state that should not announce itself.
	Presentation,
}

/// An empty, loading or error state; mount actions in [`EmptyHandle::actions`].
pub struct Empty<A: 'static> {
	icon:  Option<AnyIcon>,
	title: String,
	body:  String,
	size:  EmptySize,
	kind:  EmptyKind,
	skin:  EmptySkin,
	slots: bool,
	app:   PhantomData<fn() -> A>,
}

impl<A: 'static> Default for Empty<A> {
	fn default() -> Self {
		Self {
			icon:  None,
			title: String::new(),
			body:  String::new(),
			size:  EmptySize::Center,
			kind:  EmptyKind::Empty,
			skin:  EmptySkin::default(),
			slots: false,
			app:   PhantomData,
		}
	}
}

impl<A: 'static> Empty<A> {
	/// Sets the decorative leading icon.
	pub fn icon(mut self, icon: impl IconSet) -> Self {
		self.icon = Some(icon.any());
		self
	}

	/// Sets the title.
	pub fn title(mut self, title: impl Into<String>) -> Self {
		self.title = title.into();
		self
	}

	/// Sets the explanatory text.
	pub fn body(mut self, body: impl Into<String>) -> Self {
		self.body = body.into();
		self
	}

	/// Selects the layout size.
	pub const fn size(mut self, size: EmptySize) -> Self {
		self.size = size;
		self
	}

	/// Selects the state and announcement semantics.
	pub const fn kind(mut self, kind: EmptyKind) -> Self {
		self.kind = kind;
		self
	}

	/// Applies host-specific classes to the empty state and its parts.
	pub const fn skin(mut self, skin: EmptySkin) -> Self {
		self.skin = skin;
		self
	}

	/// Creates all content slots, including those without initial content.
	pub const fn slots(mut self) -> Self {
		self.slots = true;
		self
	}

	/// Builds the state inside an existing root node.
	pub fn mount_into(self, ui: &mut Ui<A>, root: NodeId) -> EmptyHandle {
		self.build(ui, root)
	}
}

/// Host-specific classes for an empty state and its optional grouping
/// containers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EmptySkin {
	/// Root class.
	pub root:    &'static str,
	/// Optional inner wrapper class.
	pub inner:   &'static str,
	/// Icon class.
	pub icon:    &'static str,
	/// Optional copy wrapper class.
	pub copy:    &'static str,
	/// Title class.
	pub title:   &'static str,
	/// Body class.
	pub body:    &'static str,
	/// Actions class.
	pub actions: &'static str,
}

/// The arrangement of shapes in a loading placeholder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceholderShape {
	/// Ragged lines of text.
	Text(usize),
	/// An avatar and two lines of text.
	Avatar,
	/// Table-like rows.
	Rows(usize),
	/// Side-by-side statistic tiles.
	Card(usize),
	/// A single block filling its container.
	Block,
}

/// Nodes of a loading placeholder, available for layout-dependent effects.
pub struct PlaceholderHandle {
	/// Container holding the decorative shapes.
	pub inner:  NodeId,
	/// Decorative shapes in drawing order.
	pub shapes: Vec<NodeId>,
}

impl<A: 'static> Empty<A> {
	/// Builds decorative loading shapes in a root, using a stable
	/// caller-provided seed.
	///
	/// The caller owns the root's skin and accessible label.
	pub fn placeholder(
		ui: &mut Ui<A>,
		root: NodeId,
		shape: PlaceholderShape,
		seed: u64,
	) -> PlaceholderHandle {
		ui.set_attr(root, "role", "status");
		ui.set_attr(root, "aria-busy", "true");
		let inner = placeholder_div(ui, root, "sk-in");
		ui.set_attr(inner, "aria-hidden", "true");
		let mut seed = PlaceholderSeed(seed);
		let mut shapes = Vec::new();
		match shape {
			PlaceholderShape::Text(lines) => {
				for i in 0..lines {
					let line = placeholder_div(ui, inner, "sk-line");
					let b = placeholder_bar(ui, line, "sk-t");
					let pct = if lines == 1 {
						seed.between(56.0, 88.0)
					} else if i + 1 == lines {
						seed.between(36.0, 64.0)
					} else {
						seed.between(84.0, 100.0)
					};
					ui.style(b).set(P::Width, Length::Percent(pct));
					shapes.push(b);
				}
			},
			PlaceholderShape::Avatar => {
				shapes.push(placeholder_bar(ui, inner, "sk-av"));
				let col = placeholder_div(ui, inner, "sk-col");
				for (class, lo, hi) in [("sk-name", 46.0, 66.0), ("sk-meta", 26.0, 40.0)] {
					let line = placeholder_div(ui, col, "sk-line");
					let b = placeholder_bar(ui, line, class);
					ui.style(b)
						.set(P::Width, Length::Percent(seed.between(lo, hi)));
					shapes.push(b);
				}
			},
			PlaceholderShape::Rows(rows) => {
				for _ in 0..rows {
					let row = placeholder_div(ui, inner, "sk-row");
					shapes.push(placeholder_bar(ui, row, "sk-dot"));
					let b = placeholder_bar(ui, row, "sk-bar");
					ui.style(b)
						.set(P::Width, Length::Percent(seed.between(28.0, 62.0)));
					shapes.push(b);
					let end = placeholder_bar(ui, row, "sk-end");
					ui.style(end)
						.set(P::Width, Length::Px(seed.between(28.0, 64.0).round()));
					shapes.push(end);
				}
			},
			PlaceholderShape::Card(tiles) => {
				for _ in 0..tiles {
					let tile = placeholder_div(ui, inner, "sk-tile");
					for (class, lo, hi) in
						[("sk-lbl", 36.0, 58.0), ("sk-val", 48.0, 76.0), ("sk-sub", 26.0, 46.0)]
					{
						let b = placeholder_bar(ui, tile, class);
						ui.style(b)
							.set(P::Width, Length::Percent(seed.between(lo, hi)));
						shapes.push(b);
					}
				}
			},
			PlaceholderShape::Block => shapes.push(placeholder_bar(ui, inner, "sk-blk")),
		}
		PlaceholderHandle { inner, shapes }
	}
}

fn placeholder_bar<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::I);
	ui.add_class(el, "sk-b");
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

fn placeholder_div<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str) -> NodeId {
	let el = ui.create(Tag::Div);
	ui.add_class(el, class);
	ui.append(parent, el);
	el
}

struct PlaceholderSeed(u64);

impl PlaceholderSeed {
	fn between(&mut self, lo: f32, hi: f32) -> f32 {
		self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
		let mut z = self.0;
		z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
		z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
		z ^= z >> 31;
		#[expect(clippy::cast_precision_loss, reason = "24 bits of a uniform draw")]
		let unit = (z >> 40) as f32 / (1u64 << 24) as f32;
		(lo + (hi - lo) * unit).round()
	}
}

/// Nodes of a mounted [`Empty`], including the action slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmptyHandle {
	/// The state container.
	pub root:    NodeId,
	/// The decorative icon slot, when present.
	pub icon:    Option<NodeId>,
	/// The title slot, when present.
	pub title:   Option<NodeId>,
	/// The body slot, when present.
	pub body:    Option<NodeId>,
	/// The action slot for buttons or other children.
	pub actions: NodeId,
}
impl Handle for EmptyHandle {
	fn root(&self) -> NodeId {
		self.root
	}
}

impl<A: 'static> Empty<A> {
	fn build(self, ui: &mut Ui<A>, root: NodeId) -> EmptyHandle {
		ui.add_class(root, "kit-empty");
		if self.skin.root.is_empty() {
			ui.add_class(root, "standard");
		}
		if self.size == EmptySize::Inline {
			ui.add_class(root, "inline");
		}
		if !self.skin.root.is_empty() {
			ui.add_class(root, self.skin.root);
		}
		ui.set_attr(root, "role", match self.kind {
			EmptyKind::Presentation => "presentation",
			EmptyKind::Error => "alert",
			EmptyKind::Empty | EmptyKind::Loading => "status",
		});
		if self.kind == EmptyKind::Error {
			ui.add_class(root, "error");
		}
		if self.kind == EmptyKind::Loading {
			ui.set_attr(root, "aria-busy", "true");
		}
		let part = |ui: &mut Ui<A>, parent, tag, class: &str| {
			let node = ui.create(tag);
			if !class.is_empty() {
				ui.add_class(node, class);
			}
			ui.append(parent, node);
			node
		};
		let inner = if self.skin.inner.is_empty() {
			root
		} else {
			part(ui, root, Tag::Div, self.skin.inner)
		};
		let icon = if self.icon.is_some() || self.slots {
			let node = part(ui, inner, Tag::Span, self.skin.icon);
			ui.add_class(node, "kit-empty-icon");
			ui.set_attr(node, "aria-hidden", "true");
			if let Some(icon) = self.icon {
				super::decorative_icon(ui, icon, node);
			}
			Some(node)
		} else {
			None
		};
		let copy = if self.skin.copy.is_empty() {
			inner
		} else {
			part(ui, inner, Tag::Div, self.skin.copy)
		};
		let mut text_part = |text: &str, class: &str, extra: &str| {
			if text.is_empty() && !self.slots {
				return None;
			}
			let node = part(ui, copy, Tag::Div, extra);
			ui.add_class(node, class);
			if !text.is_empty() {
				ui.append_text(node, text);
			}
			Some(node)
		};
		let title = text_part(&self.title, "kit-empty-title", self.skin.title);
		let body = text_part(&self.body, "kit-empty-body", self.skin.body);
		let actions = part(ui, inner, Tag::Div, self.skin.actions);
		ui.add_class(actions, "kit-empty-actions");
		EmptyHandle { root, icon, title, body, actions }
	}
}

impl<A: 'static> Component<A> for Empty<A> {
	type Handle = EmptyHandle;

	fn mount(self, ui: &mut Ui<A>, parent: NodeId) -> EmptyHandle {
		let root = ui.create(Tag::Div);
		let handle = self.build(ui, root);
		ui.append(parent, root);
		handle
	}
}
