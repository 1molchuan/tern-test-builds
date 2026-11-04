//! Text fields as a host's text system reads and edits them (iOS and
//! Android keyboards reading the words around the caret, Apple Pencil
//! writing into fields): which fields take handwriting
//! ([`Document::takes_handwriting`], [`Document::handwriting_fields`]),
//! where the focused one's characters sit ([`Document::field_lines`]),
//! focusing the field written in ([`super::InputEvent::FocusField`]) and
//! moving its selection ([`super::InputEvent::Select`]) before the text
//! system types over it.
//!
//! An input whose value is not the text it edits (a terminal's IME field
//! standing in for a program's composer) shows the host the app's text
//! instead ([`Document::set_host_text`]): the host's selection requests
//! then reach the app as [`BeforeInput::Select`], and its typing arrives as
//! the input's usual text and keys. Touches select in it the same way:
//! where the host's text interaction edits it
//! ([`Document::host_interacts`]) the host handles fingers inside its
//! frame; elsewhere a long press or double tap there selects a word and
//! its selection shows drag handles ([`super::handles`]).

use accesskit::Role;
use stencil_textbuf::segment;

use super::{
	BeforeInput, edit, field, focus,
	glyphs::{self, LineGeom},
};
use crate::{
	Atom, Document, HasUi, NodeId, Tag,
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

/// The text an app keeps for a focused input in place of its value, which
/// the host's text system reads and edits as the field's
/// ([`Document::set_host_text`]).
///
/// A terminal's hidden IME field reports the program's composer this way,
/// so a keyboard's suggestions and autocorrection see the words around the
/// caret.
///
/// The app answers edits at once: a [`BeforeInput::Select`] moves its
/// selection, then the input's text and keys replace it as a text field's
/// would, and the next report shows the result (predicted, while a program
/// that owns the text has yet to echo it).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostText {
	/// The text.
	pub text:      String,
	/// The selection as `(anchor, focus)` byte offsets into `text` (equal
	/// for a caret); clamped to character boundaries.
	pub selection: (usize, usize),
	/// The text's box, viewport CSS px: handwriting that starts inside it
	/// goes to it.
	pub frame:     gfx::Rect,
	/// The caret's box as the app draws it, viewport CSS px: where the host
	/// shows its caret while `lines` are unknown.
	pub caret:     gfx::Rect,
	/// Its visual lines, as [`Document::field_lines`] reports a field's;
	/// empty while the app cannot tell (before layout, or while the text
	/// drawn is not yet `text`).
	pub lines:     Vec<FieldLine>,
}

impl Document {
	/// Reports the text the app keeps for input `node` (see [`HostText`]),
	/// or (`None`) that its value is its text again. Call whenever the text,
	/// selection or layout changes, including from the handlers of the
	/// edits it answers: drivers send the focused input's to the host after
	/// every event and frame.
	pub fn set_host_text(&mut self, node: NodeId, text: Option<HostText>) {
		let Some(n) = self.nodes.get_mut(node) else {
			return;
		};
		let text = text.map(|mut text| {
			let floor = |at: usize| segment::floor_char(&text.text, at.min(text.text.len()));
			text.selection = (floor(text.selection.0), floor(text.selection.1));
			text
		});
		if n.input.host_text.as_deref() != text.as_ref() {
			n.input.host_text = text.map(Box::new);
			// Its selection may show handles, which go where it is now.
			if self.host.caps.selection_handles != crate::SelectionHandles::None {
				self.request_scene();
			}
		}
	}

	/// Whether the host's text interaction
	/// ([`crate::HostCaps::text_interaction`]) edits input `node`: it is
	/// focused and takes handwriting or keeps host text. The document then
	/// paints neither its caret nor its selection, and a finger's press on
	/// it (or inside its host text's frame) neither moves them nor
	/// long-presses.
	pub(crate) fn host_interacts(&self, node: NodeId) -> bool {
		self.host.caps.text_interaction
			&& self.input.focused == Some(node)
			&& (self.host_text(node).is_some() || self.takes_handwriting(node))
	}

	/// The text the app keeps for input `node` ([`Document::set_host_text`]).
	pub fn host_text(&self, node: NodeId) -> Option<&HostText> {
		self.nodes.get(node)?.input.host_text.as_deref()
	}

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
				let frame = self.rect_now(node);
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
		let value = n.input.field().value.as_str();
		let origin = n
			.layout
			.inline
			.as_ref()
			.map_or_default(|inline| inline.origin);
		let scroll = if n.tag() == Some(Tag::Textarea) {
			n.scroll
		} else {
			[n.input.scroll_x, 0.0]
		};
		let border = self.rect_now(node);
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
/// boundaries), or of the text the app keeps for the focused input
/// ([`HostText`]), which hears of it as [`BeforeInput::Select`]. Returns
/// whether an input took it.
pub(super) fn select<A: HasUi>(app: &mut A, anchor: usize, focus_at: usize) -> bool {
	let doc: &mut Document = app.ui();
	if let Some(node) = doc.focused().filter(|&n| doc.host_text(n).is_some()) {
		edit::deliver(app, node, BeforeInput::Select { anchor, focus: focus_at });
		return true;
	}
	let Some(node) = focus::focused_field(doc) else {
		return false;
	};
	let value = doc.node(node).input.field().value.as_str();
	let floor = |at: usize| segment::floor_char(value, at.min(value.len()));
	let (anchor, caret) = (floor(anchor), floor(focus_at));
	field::select(doc, node, caret, anchor);
	true
}

/// The character boundary in the text `lines` lay out nearest viewport
/// point `pos`: on the line nearest it vertically (the first at a tie), the
/// stop nearest it horizontally. `None` without lines.
pub(super) fn offset_at(lines: &[FieldLine], pos: [f32; 2]) -> Option<usize> {
	let gap = |line: &FieldLine| {
		(line.rect.y - pos[1])
			.max(pos[1] - line.rect.bottom())
			.max(0.0)
	};
	let line = lines.iter().min_by(|a, b| gap(a).total_cmp(&gap(b)))?;
	line
		.stops
		.iter()
		.min_by(|a, b| (a.1 - pos[0]).abs().total_cmp(&(b.1 - pos[0]).abs()))
		.map(|stop| stop.0)
}

/// A touch selects the word at viewport point `pos` in the text the app
/// keeps for input `node` ([`HostText`]): the app hears of it as
/// [`BeforeInput::Select`]. Returns the word's byte range; `None` (nothing
/// delivered) without host text or its lines.
pub(super) fn select_word<A: HasUi>(
	app: &mut A,
	node: NodeId,
	pos: [f32; 2],
) -> Option<(usize, usize)> {
	let text = app.ui().host_text(node)?;
	let at = offset_at(&text.lines, pos)?;
	let (anchor, focus) = segment::word_at(text.text.as_str(), at);
	edit::deliver(app, node, BeforeInput::Select { anchor, focus });
	Some((anchor, focus))
}

/// The finger whose long press selected word `origin` of input `node`'s
/// host text moved to `pos`: the selection grows by words to the one
/// there, keeping `origin`, and the app hears of each change as
/// [`BeforeInput::Select`].
pub(super) fn drag_words<A: HasUi>(
	app: &mut A,
	node: NodeId,
	origin: (usize, usize),
	pos: [f32; 2],
) {
	let doc: &mut Document = app.ui();
	if doc.input.focused != Some(node) {
		return;
	}
	let Some(text) = doc.host_text(node) else {
		return;
	};
	let Some(at) = offset_at(&text.lines, pos) else {
		return;
	};
	let (a, b) = segment::word_at(text.text.as_str(), at);
	let (anchor, focus) = if a < origin.0 {
		(origin.1, a)
	} else {
		(origin.0, b.max(origin.1))
	};
	if text.selection != (anchor, focus) {
		edit::deliver(app, node, BeforeInput::Select { anchor, focus });
	}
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
