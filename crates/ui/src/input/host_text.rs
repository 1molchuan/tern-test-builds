//! Text fields as a host's text system reads and edits them, for Apple
//! Pencil writing into fields (iPadOS Scribble): which fields take
//! handwriting ([`Document::takes_handwriting`],
//! [`Document::handwriting_fields`]), where the focused one's characters sit
//! ([`Document::field_lines`]), focusing the field written in
//! ([`super::InputEvent::FocusField`]) and moving its selection
//! ([`super::InputEvent::Select`]) before the text system types over it.

use accesskit::Role;
use stencil_textbuf::segment;

use super::{
	field, focus,
	glyphs::{self, LineGeom},
};
use crate::{
	Atom, Document, NodeId, Tag,
	css::{Keyword, Property},
	gfx, paint,
};

#[cfg(test)]
mod tests;

/// One visual line of a text field's value, in viewport CSS px
/// ([`Document::field_lines`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FieldLine {
	/// The line's box: its text's left and right edges, the line's top and
	/// height.
	pub rect:  gfx::Rect,
	/// The line's character boundaries in order: the value byte offset
	/// where each character (grapheme cluster) starts with its left edge's
	/// x, then the line's end with its right edge. A line that ends in a
	/// line break ends before it; an empty line has its one stop.
	pub stops: Vec<(usize, f32)>,
}

impl Document {
	/// Whether text field `node` takes handwriting: an `<input>` or
	/// `<textarea>` that is editable (not `disabled` or `readonly`), not a
	/// password, and can be hit (not `pointer-events: none | -stencil-wheel`
	/// or hidden).
	pub fn takes_handwriting(&self, node: NodeId) -> bool {
		if !field::is_field(self, node) {
			return false;
		}
		let n = self.node(node);
		let style = &n.style.computed;
		let password = n.tag() == Some(Tag::Input)
			&& crate::a11y::roles::input_role(n, Atom::new("type")) == Role::PasswordInput;
		n.attr(Atom::new("disabled")).is_none()
			&& n.attr(Atom::new("readonly")).is_none()
			&& !password
			&& !matches!(
				style.keyword(Property::PointerEvents),
				Some(Keyword::None | Keyword::StencilWheel)
			)
			&& !matches!(
				style.keyword(Property::Visibility),
				Some(Keyword::Hidden | Keyword::Collapse)
			)
	}

	/// The text fields taking handwriting that show inside viewport rect
	/// `rect` (topmost at the middle of their part in it), with their
	/// boxes in viewport CSS px.
	pub fn handwriting_fields(&self, rect: gfx::Rect) -> Vec<(NodeId, gfx::Rect)> {
		self
			.nodes
			.iter()
			.filter(|(node, n)| {
				n.tag().is_some_and(Tag::is_text_field) && self.takes_handwriting(*node)
			})
			.filter_map(|(node, _)| {
				let frame = paint::client_rect(self, node);
				let shown = frame.intersect(&rect);
				if shown.is_empty() {
					return None;
				}
				let hit = paint::hit_test(self, shown.x + shown.w * 0.5, shown.y + shown.h * 0.5)?;
				self
					.inclusive_ancestors(hit)
					.any(|el| el == node)
					.then_some((node, frame))
			})
			.collect()
	}

	/// The visual lines of text field `node`'s value with the left edge of
	/// each character, in viewport CSS px. Empty before layout and while the
	/// value is empty (the placeholder shows) or composing.
	pub fn field_lines(&self, node: NodeId) -> Vec<FieldLine> {
		let Some(para) = glyphs::paragraph(self, node) else {
			return Vec::new();
		};
		let n = self.node(node);
		let value = n.input.value.as_str();
		let origin = n
			.layout
			.inline
			.as_ref()
			.map_or([0.0; 2], |inline| inline.origin);
		let scroll = if n.tag() == Some(Tag::Textarea) {
			n.scroll
		} else {
			[n.input.scroll_x, 0.0]
		};
		let border = paint::client_rect(self, node);
		let (dx, dy) = (border.x + origin[0] - scroll[0], border.y + origin[1] - scroll[1]);
		let mut geom = LineGeom::default();
		glyphs::lines(para, value)
			.enumerate()
			.map(|(line, range)| {
				geom.load(para, line, range.end);
				let end = if value[range.clone()].ends_with('\n') {
					range.end - 1
				} else {
					range.end
				};
				let mut stops = Vec::new();
				let mut at = range.start;
				while at < end {
					stops.push((at, dx + geom.x(value, at)));
					at = segment::next_grapheme(value, at).min(end);
				}
				stops.push((end, dx + geom.x(value, end)));
				let (left, right) = stops
					.iter()
					.fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(_, x)| {
						(lo.min(x), hi.max(x))
					});
				let l = &para.lines[line];
				FieldLine { rect: gfx::Rect::new(left, dy + l.y, right - left, l.height), stops }
			})
			.collect()
	}
}

/// The host's text system moved the focused text field's selection to
/// bytes `anchor..focus` of its value (clamped and floored to character
/// boundaries). Returns whether a field took it.
pub(super) fn select(doc: &mut Document, anchor: usize, focus_at: usize) -> bool {
	let Some(node) = focus::focused_field(doc) else {
		return false;
	};
	let value = doc.node(node).input.value.as_str();
	let floor = |at: usize| segment::floor_char(value, at.min(value.len()));
	let (anchor, caret) = (floor(anchor), floor(focus_at));
	field::select(doc, node, caret, anchor);
	true
}

/// The host's text system is about to write into text field `node`: it
/// takes focus (as a press would give it) with its caret nearest viewport
/// point `pos`, unless it had focus already. Returns whether it took
/// handwriting.
pub(super) fn focus_field(doc: &mut Document, node: NodeId, pos: [f32; 2]) -> bool {
	if !doc.contains(node) || !doc.takes_handwriting(node) {
		return false;
	}
	if doc.focused() == Some(node) {
		return true;
	}
	focus::set_focus(doc, Some(node), focus::FocusType::Mouse);
	if let Some(at) = field::offset_at(doc, node, pos) {
		field::select(doc, node, at, at);
	}
	true
}
