//! Scroll anchoring inside a surface block. The [`crate::Ruler`] holds the
//! viewport's top on a child of the block's view, but content settling
//! inside that child above the viewport (a nested window measuring the
//! estimates it mounted, an image decoding) moves what shows without moving
//! the ruler. An [`Anchor`] is the laid-out element at the viewport's top,
//! which the viewport keeps to as that content settles, as CSS scroll
//! anchoring does.

use stencil_ui::{
	NodeId, Ui,
	css::{Keyword, Property},
};

/// Elements an [`Anchor`] keeps: the one at the viewport's top and its
/// nearest ancestors.
const DEPTH: usize = 8;
/// The class of the spacers `stencil-surface`'s windows (the transcript, a
/// code block, Markdown, a column) stand in for unmounted content with.
const SPACER: &str = "sf-pad";

/// The element at a viewport's top and its nearest ancestors inside the
/// block, each with how far below that top its own top sat (px; negative
/// above it): when a view rebuilt the element's subtree, the nearest
/// ancestor still in the block holds the viewport instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
	/// The element first, then its ancestors, nearest first.
	chain: [(NodeId, f64); DEPTH],
	/// How many of `chain` are set.
	len:   usize,
}

impl Anchor {
	/// The anchor of a viewport whose top is `y` px into block element
	/// `block`: the first element in document order that starts at or
	/// below `y`, else the deepest one straddling it; elements out of flow
	/// are passed over. Where that is a [`SPACER`] standing in for unmounted
	/// content, the window holding it is the anchor: the window lays out
	/// what the spacer stands for at the same offset from its top once it
	/// mounts it, while the spacer's own top drops by every row mounted
	/// before it (a trailing spacer, or the whole of a window scrolled out
	/// of view, as the viewport comes back up into it). Nor is what follows
	/// the spacer: content mounting in its place would push that, and the
	/// viewport, by its height. Reads the layout as last flushed.
	pub fn find<A: 'static>(ui: &Ui<A>, block: NodeId, y: f64) -> Option<Self> {
		let mut anchor = Self { chain: [(NodeId::default(), 0.0); DEPTH], len: 0 };
		let mut at = block;
		'down: loop {
			for &el in ui.children(at) {
				let node = ui.node(el);
				let h = f64::from(node.layout.height);
				if node.pseudo.is_some()
					|| !node.layout.has_box
					|| h <= 0.0
					|| matches!(
						node.style.computed.keyword(Property::Position),
						Some(Keyword::Absolute | Keyword::Fixed)
					) {
					continue;
				}
				let top = f64::from(ui.offset_in(el, block)[1]);
				if top + h <= y {
					continue;
				}
				if ui.has_class(el, SPACER) {
					break 'down;
				}
				anchor.push(el, top - y);
				if top >= y {
					break 'down;
				}
				at = el;
				continue 'down;
			}
			break;
		}
		(anchor.len > 0).then_some(anchor)
	}

	/// This anchor for a viewport whose top moved `by` px down the block:
	/// the same elements, each that much nearer the top.
	#[must_use]
	pub fn moved(mut self, by: f64) -> Self {
		for (_, below) in &mut self.chain[..self.len] {
			*below -= by;
		}
		self
	}

	/// Adds `el`, a descendant of those kept, as the element: the deepest
	/// [`DEPTH`] stay.
	fn push(&mut self, el: NodeId, below: f64) {
		self.chain.copy_within(0..DEPTH - 1, 1);
		self.chain[0] = (el, below);
		self.len = (self.len + 1).min(DEPTH);
	}

	/// The y inside `block` the viewport's top keeps to: by the element as
	/// laid out now, else by its nearest ancestor still in the block; `None`
	/// once none is.
	pub fn top<A: 'static>(self, ui: &Ui<A>, block: NodeId) -> Option<f64> {
		self.chain[..self.len].iter().find_map(|&(el, below)| {
			let held =
				ui.contains(el) && ui.node(el).layout.has_box && ui.ancestors(el).any(|a| a == block);
			held.then(|| f64::from(ui.offset_in(el, block)[1]) - below)
		})
	}
}
