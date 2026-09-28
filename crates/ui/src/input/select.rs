//! Document text selection in `user-select: text` regions: pointer selection
//! by character, word (double click) and paragraph (triple click), the
//! per-text-node ranges paint highlights, and copying.
//!
//! Positions are `(text node, byte offset)`, found by hit-testing the inline
//! formatting context ([`crate::layout::InlineLayout`]) under the pointer.

use std::cmp::Ordering;

use smallvec::SmallVec;

use super::{Drag, Selection, TextPos, Unit, textops};
use crate::{
	Document, NodeId, NodeKind, Tag,
	css::{Keyword, Property},
	layout::InlineLayout,
	paint,
};

/// The text of `node` when it is a live text node.
fn text_of(doc: &Document, node: NodeId) -> Option<&str> {
	match &doc.nodes.get(node)?.kind {
		NodeKind::Text(text) => Some(text),
		NodeKind::Element(_) => None,
	}
}

/// Whether text inside `node` is selectable: the nearest non-`auto` computed
/// `user-select` decides (`none` → no), defaulting to yes at the root.
pub(super) fn selectable(doc: &Document, node: NodeId) -> bool {
	for n in std::iter::once(node).chain(doc.ancestors(node)) {
		let element = doc.node(n);
		if element.is_text() {
			continue;
		}
		match element.style.computed.keyword(Property::UserSelect) {
			Some(Keyword::None) => return false,
			Some(Keyword::Text | Keyword::All | Keyword::Contain) => return true,
			_ => {},
		}
	}
	true
}

/// Whether a pointer press on `target` may start a document selection
/// (selectable, and not inside a button or text field).
pub(super) fn can_start(doc: &Document, target: NodeId) -> bool {
	!std::iter::once(target)
		.chain(doc.ancestors(target))
		.any(|n| matches!(doc.node(n).tag(), Some(Tag::Button | Tag::Input | Tag::Textarea)))
		&& selectable(doc, target)
}

/// Whether `inline` contains any text span.
fn has_text(doc: &Document, inline: &InlineLayout) -> bool {
	inline
		.spans
		.iter()
		.any(|&span| text_of(doc, span).is_some())
}

/// The inline formatting contexts `holder` lays out (its own plus anonymous
/// ones in mixed block/inline content).
fn ifcs(doc: &Document, holder: NodeId) -> impl Iterator<Item = &InlineLayout> {
	let layout = &doc.node(holder).layout;
	layout.inline.iter().chain(layout.anonymous.iter())
}

/// The IFC holder (nearest ancestor block) whose inline content includes
/// `node`, with that IFC.
fn inline_layout(doc: &Document, node: NodeId) -> Option<(NodeId, &InlineLayout)> {
	doc.ancestors(node).find_map(|holder| {
		ifcs(doc, holder)
			.find(|inline| inline.spans.contains(&node))
			.map(|inline| (holder, inline))
	})
}

/// Viewport point → paragraph coordinates of `inline` held by `holder`.
fn paragraph_point(
	doc: &Document,
	holder: NodeId,
	inline: &InlineLayout,
	pos: [f32; 2],
) -> Option<[f32; 2]> {
	let [x, y] = paint::to_local(doc, holder, pos[0], pos[1])?;
	let scroll = doc.node(holder).scroll;
	Some([x + scroll[0] - inline.origin[0], y + scroll[1] - inline.origin[1]])
}

/// The IFC of `holder` vertically nearest to paragraph-space point `pos`.
fn pick_ifc(doc: &Document, holder: NodeId, pos: [f32; 2]) -> Option<&InlineLayout> {
	let mut best: Option<(f32, &InlineLayout)> = None;
	for inline in ifcs(doc, holder) {
		if !has_text(doc, inline) {
			continue;
		}
		let Some([_, y]) = paragraph_point(doc, holder, inline, pos) else {
			continue;
		};
		let distance = (-y).max(y - inline.paragraph.height).max(0.0);
		if best.is_none_or(|(d, _)| distance < d) {
			best = Some((distance, inline));
		}
	}
	best.map(|(_, inline)| inline)
}

/// The IFC containing `element`'s inline content: its own when it holds
/// one, else the one an inline `element` participates in.
fn ifc_of(doc: &Document, element: NodeId, pos: [f32; 2]) -> Option<(NodeId, &InlineLayout)> {
	if let Some(inline) = pick_ifc(doc, element, pos) {
		return Some((element, inline));
	}
	let node = doc.node(element);
	if node.layout.has_box && !node.is_text() {
		return None;
	}
	inline_layout(doc, element)
}

/// The text position nearest to `pos` inside `inline`.
fn position_in(
	doc: &Document,
	holder: NodeId,
	inline: &InlineLayout,
	pos: [f32; 2],
) -> Option<TextPos> {
	let [x, y] = paragraph_point(doc, holder, inline, pos)?;
	let (span, offset) = inline.paragraph.hit(x, y);
	let span = (span as usize).min(inline.spans.len());
	if let Some(&node) = inline.spans.get(span)
		&& let Some(text) = text_of(doc, node)
	{
		return Some((node, textops::floor_char(text, offset)));
	}
	// A box or empty inline: the end of the text before it, else the start of
	// the text after it.
	inline.spans[..span]
		.iter()
		.rev()
		.find_map(|&n| text_of(doc, n).map(|text| (n, text.len())))
		.or_else(|| {
			inline
				.spans
				.iter()
				.skip(span + 1)
				.find_map(|&n| text_of(doc, n).map(|_| (n, 0)))
		})
}

/// The IFC holder inside `element` vertically nearest to `pos` (pointer over
/// a block's padding or gaps between paragraphs).
fn nearest_holder(doc: &Document, element: NodeId, pos: [f32; 2]) -> Option<NodeId> {
	let mut best: Option<(f32, NodeId)> = None;
	let mut stack: SmallVec<[NodeId; 32]> = SmallVec::new();
	stack.push(element);
	while let Some(node) = stack.pop() {
		let n = doc.node(node);
		if ifcs(doc, node).any(|inline| has_text(doc, inline)) {
			let rect = paint::client_rect(doc, node);
			let distance = (rect.y - pos[1]).max(pos[1] - (rect.y + rect.h)).max(0.0);
			if best.is_none_or(|(d, _)| distance < d) {
				best = Some((distance, node));
			}
		}
		stack.extend(n.children.iter().rev().copied());
	}
	best.map(|(_, node)| node)
}

/// The selectable text position under (or nearest to) viewport point `pos`
/// over `element`.
pub(super) fn position_from_point(
	doc: &Document,
	element: NodeId,
	pos: [f32; 2],
) -> Option<TextPos> {
	let at = if let Some((holder, inline)) = ifc_of(doc, element, pos) {
		position_in(doc, holder, inline, pos)
	} else {
		let holder = nearest_holder(doc, element, pos)?;
		let inline = pick_ifc(doc, holder, pos)?;
		position_in(doc, holder, inline, pos)
	}?;
	doc.parent(at.0)
		.is_some_and(|p| selectable(doc, p))
		.then_some(at)
}

/// Whether viewport point `pos` over `element` is over selectable text
/// glyphs (the I-beam cursor for `cursor: auto`).
pub(super) fn over_text(doc: &Document, element: NodeId, pos: [f32; 2]) -> bool {
	if !can_start(doc, element) {
		return false;
	}
	let Some((holder, inline)) = ifc_of(doc, element, pos) else {
		return false;
	};
	let Some([x, y]) = paragraph_point(doc, holder, inline, pos) else {
		return false;
	};
	inline.paragraph.lines.iter().any(|line| {
		y >= line.y
			&& y < line.y + line.height
			&& line.runs.iter().any(|run| {
				x >= run.x
					&& x < run.x + run.width
					&& inline
						.spans
						.get(run.span as usize)
						.is_some_and(|&span| text_of(doc, span).is_some())
			})
	})
}

/// The word around text position `at`.
fn word_range(doc: &Document, at: TextPos) -> (TextPos, TextPos) {
	let (node, offset) = at;
	let (start, end) =
		text_of(doc, node).map_or((offset, offset), |text| textops::word_at(text, offset));
	((node, start), (node, end))
}

/// The whole inline formatting context around text position `at`.
fn paragraph_range(doc: &Document, at: TextPos) -> (TextPos, TextPos) {
	let whole = ((at.0, 0), (at.0, text_of(doc, at.0).map_or(0, str::len)));
	let Some((_, inline)) = inline_layout(doc, at.0) else {
		return whole;
	};
	let first = inline
		.spans
		.iter()
		.find_map(|&n| text_of(doc, n).map(|_| (n, 0)));
	let last = inline
		.spans
		.iter()
		.rev()
		.find_map(|&n| text_of(doc, n).map(|text| (n, text.len())));
	match (first, last) {
		(Some(first), Some(last)) => (first, last),
		_ => whole,
	}
}

/// Primary press on selectable `target`: starts a selection (collapsed,
/// word, paragraph; shift extends) and returns the drag that extends it.
pub(super) fn pointer_down(
	doc: &mut Document,
	target: NodeId,
	pos: [f32; 2],
	clicks: u32,
	extend: bool,
) -> Option<Drag> {
	let Some(at) = position_from_point(doc, target, pos) else {
		set_selection(doc, None);
		return None;
	};
	let (anchor, focus, unit, origin) = match clicks {
		0 | 1 => match doc.input.selection {
			Some(selection) if extend => {
				(selection.anchor, at, Unit::Char, (selection.anchor, selection.anchor))
			},
			_ => (at, at, Unit::Char, (at, at)),
		},
		2 => {
			let (a, b) = word_range(doc, at);
			(a, b, Unit::Word, (a, b))
		},
		_ => {
			let (a, b) = paragraph_range(doc, at);
			(a, b, Unit::Paragraph, (a, b))
		},
	};
	set_selection(doc, Some(Selection { anchor, focus }));
	Some(Drag::Text { unit, origin })
}

/// Pointer moved to `pos` over `element` while selecting.
pub(super) fn drag(
	doc: &mut Document,
	element: NodeId,
	unit: Unit,
	origin: (TextPos, TextPos),
	pos: [f32; 2],
) {
	let Some(at) = position_from_point(doc, element, pos) else {
		return;
	};
	let (anchor, focus) = match unit {
		Unit::Char => (origin.0, at),
		Unit::Word => extend_unit(doc, origin, word_range(doc, at)),
		Unit::Paragraph => extend_unit(doc, origin, paragraph_range(doc, at)),
	};
	set_selection(doc, Some(Selection { anchor, focus }));
}

/// Anchor/focus when extending a word or paragraph selection `origin` to the
/// unit `(a, b)` under the pointer.
fn extend_unit(
	doc: &Document,
	origin: (TextPos, TextPos),
	(a, b): (TextPos, TextPos),
) -> (TextPos, TextPos) {
	if cmp_pos(doc, a, origin.0) == Ordering::Less {
		(origin.1, a)
	} else if cmp_pos(doc, b, origin.1) == Ordering::Greater {
		(origin.0, b)
	} else {
		origin
	}
}

/// Replaces the document selection and repaints what changed.
pub(super) fn set_selection(doc: &mut Document, selection: Option<Selection>) {
	if doc.input.selection == selection {
		return;
	}
	let old = doc.input.ordered;
	doc.input.selection = selection;
	doc.input.ordered = selection.map(|s| {
		if cmp_pos(doc, s.focus, s.anchor) == Ordering::Less {
			(s.focus, s.anchor)
		} else {
			(s.anchor, s.focus)
		}
	});
	if let Some(range) = old {
		repaint(doc, range);
	}
	if let Some(range) = doc.input.ordered {
		repaint(doc, range);
	}
}

/// Marks the text nodes of a range (and the boxes painting them) for repaint.
fn repaint(doc: &mut Document, (start, end): (TextPos, TextPos)) {
	if start == end || !doc.contains(start.0) || !doc.contains(end.0) {
		return;
	}
	let mut texts = Vec::new();
	walk(doc, start.0, end.0, |node| {
		if doc.node(node).is_text() {
			texts.push(node);
		}
	});
	for text in texts {
		doc.mark_paint(text);
		if let Some(parent) = doc.parent(text) {
			doc.mark_paint(parent);
		}
		if let Some((holder, _)) = inline_layout(doc, text) {
			doc.mark_paint(holder);
		}
	}
}

/// Tree order of two nodes (ancestors first).
fn cmp_nodes(doc: &Document, a: NodeId, b: NodeId) -> Ordering {
	if a == b {
		return Ordering::Equal;
	}
	let chain = |node: NodeId| {
		let mut chain: SmallVec<[NodeId; 32]> =
			std::iter::once(node).chain(doc.ancestors(node)).collect();
		chain.reverse();
		chain
	};
	let (ca, cb) = (chain(a), chain(b));
	let common = ca.iter().zip(&cb).take_while(|(x, y)| x == y).count();
	if common == ca.len() {
		return Ordering::Less;
	}
	if common == cb.len() {
		return Ordering::Greater;
	}
	let Some(parent) = common.checked_sub(1).map(|i| ca[i]) else {
		return Ordering::Equal;
	};
	let (x, y) = (ca[common], cb[common]);
	for &child in doc.children(parent) {
		if child == x {
			return Ordering::Less;
		}
		if child == y {
			return Ordering::Greater;
		}
	}
	Ordering::Equal
}

/// Document order of two text positions.
fn cmp_pos(doc: &Document, a: TextPos, b: TextPos) -> Ordering {
	cmp_nodes(doc, a.0, b.0).then(a.1.cmp(&b.1))
}

/// Visits nodes in tree order from `from` through `to` (inclusive).
fn walk(doc: &Document, from: NodeId, to: NodeId, mut visit: impl FnMut(NodeId)) {
	let mut stack: SmallVec<[(NodeId, usize); 32]> = SmallVec::new();
	let mut child = from;
	while let Some(parent) = doc.node(child).parent {
		let index = doc
			.children(parent)
			.iter()
			.position(|&c| c == child)
			.unwrap_or(0);
		stack.push((parent, index));
		child = parent;
	}
	stack.reverse();
	let mut node = from;
	loop {
		visit(node);
		if node == to {
			return;
		}
		if let Some(&first) = doc.children(node).first() {
			stack.push((node, 0));
			node = first;
			continue;
		}
		loop {
			let Some((parent, index)) = stack.last_mut() else {
				return;
			};
			let children = doc.children(*parent);
			if *index + 1 < children.len() {
				*index += 1;
				node = children[*index];
				break;
			}
			stack.pop();
		}
	}
}

/// The selected byte range of text node `text` (see
/// [`super::selection_range`]).
pub(super) fn range_in(doc: &Document, text: NodeId) -> Option<(usize, usize)> {
	let (start, end) = doc.input.ordered?;
	if start == end || !doc.contains(start.0) || !doc.contains(end.0) {
		return None;
	}
	let len = text_of(doc, text)?.len();
	let from = if text == start.0 {
		start.1
	} else if cmp_nodes(doc, text, start.0) == Ordering::Greater {
		0
	} else {
		return None;
	};
	let to = if text == end.0 {
		end.1.min(len)
	} else if cmp_nodes(doc, text, end.0) == Ordering::Less {
		len
	} else {
		return None;
	};
	(from < to && doc.parent(text).is_some_and(|p| selectable(doc, p))).then_some((from, to))
}

/// The selected text (see [`super::selection_text`]).
pub(super) fn text(doc: &Document) -> String {
	let mut out = String::new();
	let Some((start, end)) = doc.input.ordered else {
		return out;
	};
	if start == end || !doc.contains(start.0) || !doc.contains(end.0) {
		return out;
	}
	let mut last_holder = None;
	walk(doc, start.0, end.0, |node| {
		let Some(text) = text_of(doc, node) else {
			return;
		};
		let Some(parent) = doc.parent(node) else {
			return;
		};
		if !selectable(doc, parent)
			|| doc
				.node(parent)
				.style
				.computed
				.is(Property::Display, Keyword::None)
		{
			return;
		}
		let from = if node == start.0 {
			textops::floor_char(text, start.1)
		} else {
			0
		};
		let to = if node == end.0 {
			textops::floor_char(text, end.1)
		} else {
			text.len()
		};
		if from >= to {
			return;
		}
		let holder = inline_layout(doc, node).map(|(holder, inline)| (holder, inline.origin));
		if !out.is_empty() && holder != last_holder {
			out.push('\n');
		}
		last_holder = holder;
		out.push_str(&text[from..to]);
	});
	out
}

/// Copies the document selection into [`super::InputState::copied`]; false
/// when nothing is selected.
pub(super) fn copy(doc: &mut Document) -> bool {
	let text = text(doc);
	if text.is_empty() {
		return false;
	}
	doc.input.copied = Some(text);
	true
}

impl Document {
	/// Clears the document text selection (DOM
	/// `getSelection().removeAllRanges()`).
	pub fn clear_selection(&mut self) {
		set_selection(self, None);
	}
}
