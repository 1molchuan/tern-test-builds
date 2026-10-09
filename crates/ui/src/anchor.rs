//! CSS scroll anchoring (`overflow-anchor`) for engine scroll containers.
//!
//! A vertical scroll container scrolled away from its top keeps an anchor:
//! the first in-flow box, in document order, that is not entirely above its
//! scrollport top (descending into one straddling that line for a box at or
//! below it). The anchor is chosen before a layout; when the layout moves
//! it, the container's offset moves by as much, so content changing above
//! the scrollport (estimates replaced by measured sizes, items mounted,
//! `content-visibility` revealing, a card collapsing) never moves what the
//! user is reading. A running smooth scroll, wheel glide or snap tracking
//! moves with the offset, and an anchored Scroll event
//! ([`crate::input::Event::anchored`]) reports the change.
//!
//! Anchoring is off at offset 0 (content grows below a container at its
//! top), for containers or boxes with `overflow-anchor: none` (and the boxes
//! inside the latter) and for positioned boxes, and inside a virtual
//! container mapping a very long list onto a shorter scroll range
//! ([`crate::items`]), whose items move with each scroll by design.

#[cfg(test)]
#[allow(clippy::literal_string_with_formatting_args, reason = "test CSS contains braces")]
mod tests;

use smallvec::SmallVec;

use crate::{
	Document, NodeId,
	css::{Keyword as K, Property as P},
	layout,
};

/// The anchor of one scroll container.
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
	/// The anchor box, until it goes or is chosen afresh.
	node:  Option<NodeId>,
	/// Its border-box top in the container's border box, pre-scroll, when
	/// last placed.
	top:   f32,
	/// The offset moved since `node` was chosen: choose again before the
	/// next layout.
	stale: bool,
}

/// `node`'s scroll offset changed: its anchor is chosen afresh before the
/// next layout (none while it sits at its top).
pub fn scrolled(doc: &mut Document, node: NodeId) {
	if doc.nodes[node].scroll[1] > 0.0 {
		doc.anchors
			.entry(node)
			.or_insert(Anchor { node: None, top: 0.0, stale: true })
			.stale = true;
	} else {
		doc.anchors.remove(&node);
	}
}

/// Whether `c` anchors its content: a live vertical scroll container
/// scrolled away from its top, without `overflow-anchor: none`.
fn anchoring(doc: &Document, c: NodeId) -> bool {
	let Some(node) = doc.nodes.get(c) else {
		return false;
	};
	let cs = &node.style.computed;
	node.scroll[1] > 0.0
		&& matches!(cs.keyword(P::OverflowY), Some(K::Auto | K::Scroll | K::Hidden))
		&& !cs.is(P::OverflowAnchor, K::None)
}

/// Chooses anchors for containers whose offset moved or whose anchor went,
/// against the layout as it stands (before the next one moves boxes).
pub fn select(doc: &mut Document) {
	if doc.anchors.is_empty() {
		return;
	}
	let due: SmallVec<[NodeId; 8]> = doc
		.anchors
		.iter()
		.filter(|(_, a)| a.stale || a.node.is_none())
		.map(|(&c, _)| c)
		.collect();
	for c in due {
		if !anchoring(doc, c) {
			doc.anchors.remove(&c);
			continue;
		}
		// A hidden container keeps its entry for when it shows again.
		if !doc.nodes[c].layout.has_box {
			continue;
		}
		let line = doc.nodes[c].layout.border[0] + doc.nodes[c].scroll[1];
		let node = pick(doc, c, c, 0.0, line);
		let top = node.map_or(0.0, |n| doc.offset_in(n, c)[1]);
		if let Some(a) = doc.anchors.get_mut(&c) {
			*a = Anchor { node, top, stale: false };
		}
	}
}

/// The anchor among `at`'s descendants (`at` placed `offset` px below `c`'s
/// border-box top): the first candidate box not entirely above `line`, a
/// straddling one giving way to a candidate inside it.
fn pick(doc: &Document, c: NodeId, at: NodeId, offset: f32, line: f32) -> Option<NodeId> {
	for &child in doc.children(at) {
		let n = &doc.nodes[child];
		if n.is_text() || n.pseudo.is_some() || !n.layout.has_box {
			continue;
		}
		let cs = &n.style.computed;
		if cs.is(P::OverflowAnchor, K::None)
			|| cs.is(P::Position, K::Absolute)
			|| cs.is(P::Position, K::Fixed)
		{
			continue;
		}
		let y = if layout::layout_parent(doc, child) == Some(at) {
			offset + n.layout.y
		} else {
			doc.offset_in(child, c)[1]
		};
		let bottom = y + n.layout.height;
		if bottom <= line {
			continue;
		}
		if y >= line {
			return Some(child);
		}
		let scrolls = !(cs.is(P::OverflowX, K::Visible) && cs.is(P::OverflowY, K::Visible));
		if !scrolls && let Some(inner) = pick(doc, c, child, y, line) {
			return Some(inner);
		}
		return Some(child);
	}
	None
}

/// Whether a virtual container between anchor `node` and container `c`
/// maps its items onto a shorter scroll range, moving them as it scrolls.
fn mapped(doc: &Document, c: NodeId, node: NodeId) -> bool {
	let mut at = layout::layout_parent(doc, node);
	while let Some(a) = at.filter(|&a| a != c) {
		if doc
			.virtuals
			.get(&a)
			.is_some_and(crate::items::Virtual::mapped)
		{
			return true;
		}
		at = layout::layout_parent(doc, a);
	}
	false
}

/// Whether `node` lies inside `c`'s box.
fn inside(doc: &Document, c: NodeId, node: NodeId) -> bool {
	let mut at = layout::layout_parent(doc, node);
	while let Some(a) = at {
		if a == c {
			return true;
		}
		at = layout::layout_parent(doc, a);
	}
	false
}

/// After a layout, moves every anchoring container's offset by how far its
/// anchor moved.
pub fn adjust(doc: &mut Document) {
	if doc.anchors.is_empty() {
		return;
	}
	let anchored: SmallVec<[(NodeId, NodeId, f32); 8]> = doc
		.anchors
		.iter()
		.filter(|(_, a)| !a.stale)
		.filter_map(|(&c, a)| a.node.map(|n| (c, n, a.top)))
		.collect();
	for (c, node, top) in anchored {
		let gone = !doc.contains(node)
			|| !doc.nodes[node].layout.has_box
			|| !doc.nodes[c].layout.has_box
			|| !inside(doc, c, node)
			|| mapped(doc, c, node);
		if gone {
			if let Some(a) = doc.anchors.get_mut(&c) {
				a.node = None;
			}
			continue;
		}
		let now = doc.offset_in(node, c)[1];
		let delta = now - top;
		if delta.abs() >= 1.0 / 64.0 {
			let [x, y] = doc.nodes[c].scroll;
			let to = (y + delta).clamp(0.0, doc.max_scroll(c)[1]);
			if to != y {
				doc.set_scroll_offset(c, x, to);
				crate::input::anchored(doc, c, [0.0, to - y]);
			}
		}
		// The offset write marked it stale: it is still the anchor.
		if let Some(a) = doc.anchors.get_mut(&c) {
			*a = Anchor { node: Some(node), top: now, stale: false };
		}
	}
}
