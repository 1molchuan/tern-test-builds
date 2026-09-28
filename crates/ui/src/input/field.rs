//! Single-line text fields (`<input>`): editing at grapheme boundaries, word
//! motion, IME composition, clipboard, undo, pointer selection and keeping
//! the caret in view.
//!
//! Layout shapes the field's `value` with the preedit spliced in at `caret`
//! into `node.layout.inline` (span 0, single line, positions relative to the
//! content box); this module scrolls it horizontally via `scroll_x`.

use std::borrow::Cow;

use super::{Drag, EditCommand, EventKind, NodeInput, Preedit, Unit, dispatch::queue, textops};
use crate::{Document, NodeId, Tag, paint};

/// Caret width in CSS px.
const CARET_WIDTH: f32 = 1.0;
/// Undo steps kept per field.
const UNDO_LIMIT: usize = 100;

/// A field state saved for undo.
#[derive(Clone, Debug, Default)]
struct Snapshot {
	/// Value.
	value:  String,
	/// Caret byte offset.
	caret:  usize,
	/// Anchor byte offset.
	anchor: usize,
}

/// Kind of the last edit; consecutive edits of one kind share an undo step.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Group {
	/// Never coalesced (paste, cut, IME replacement).
	#[default]
	None,
	/// Typing.
	Typing,
	/// Single-grapheme backward deletes.
	DeletingBackward,
	/// Single-grapheme forward deletes.
	DeletingForward,
}

/// Undo/redo history of a field.
#[derive(Clone, Debug, Default)]
pub(super) struct History {
	/// States to return to, oldest first.
	undo:  Vec<Snapshot>,
	/// Undone states, most recent last.
	redo:  Vec<Snapshot>,
	/// Group of the last edit (reset by caret moves).
	group: Group,
}

/// Whether `node` is a live `<input>`.
pub(super) fn is_field(doc: &Document, node: NodeId) -> bool {
	doc.contains(node) && doc.node(node).tag() == Some(Tag::Input)
}

/// The selected byte range, ordered.
const fn range(input: &NodeInput) -> (usize, usize) {
	if input.caret < input.anchor {
		(input.caret, input.anchor)
	} else {
		(input.anchor, input.caret)
	}
}

/// The caret offset in the displayed text (value with preedit spliced in).
fn display_caret(input: &NodeInput) -> usize {
	input.caret
		+ input
			.preedit
			.as_ref()
			.map_or(0, |p| p.cursor.map_or(p.text.len(), |c| c.1))
}

/// Restarts the blink, schedules caret reveal and invalidates the field.
fn touched(doc: &mut Document, node: NodeId, value_changed: bool) {
	let now = doc.now;
	doc.node_mut(node).input.caret_epoch = now;
	if value_changed {
		doc.mark_layout(node);
		queue(doc, EventKind::Input, node);
	} else {
		doc.mark_paint(node);
	}
	doc.input.reveal = true;
}

/// Moves caret and anchor (no value change).
fn select(doc: &mut Document, node: NodeId, caret: usize, anchor: usize) {
	let input = &mut doc.node_mut(node).input;
	if let Some(history) = &mut input.history {
		history.group = Group::None;
	}
	if input.caret == caret && input.anchor == anchor {
		return;
	}
	input.caret = caret;
	input.anchor = anchor;
	touched(doc, node, false);
}

/// Saves the current state for undo unless it continues the last edit group.
fn record(input: &mut NodeInput, group: Group) {
	let snapshot =
		Snapshot { value: input.value.clone(), caret: input.caret, anchor: input.anchor };
	let history = input.history.get_or_insert_with(Box::default);
	history.redo.clear();
	if group != Group::None && history.group == group {
		return;
	}
	history.group = group;
	if history.undo.len() == UNDO_LIMIT {
		history.undo.remove(0);
	}
	history.undo.push(snapshot);
}

/// Replaces bytes `from..to` with `text`, collapsing the caret after it.
fn splice(
	doc: &mut Document,
	node: NodeId,
	from: usize,
	to: usize,
	text: &str,
	group: Group,
) -> bool {
	let input = &mut doc.node_mut(node).input;
	if from == to && text.is_empty() {
		return false;
	}
	record(input, group);
	input.value.replace_range(from..to, text);
	input.caret = from + text.len();
	input.anchor = input.caret;
	touched(doc, node, true);
	true
}

/// Inserts committed or pasted text over the selection (line breaks are
/// stripped, like a browser's single-line field) and ends any composition.
pub(super) fn insert(doc: &mut Document, node: NodeId, text: &str, group: Group) {
	let clean: Cow<'_, str> = if text.contains(['\r', '\n']) {
		Cow::Owned(text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect())
	} else {
		Cow::Borrowed(text)
	};
	let had_preedit = doc.node_mut(node).input.preedit.take().is_some();
	let (from, to) = range(&doc.node(node).input);
	if !splice(doc, node, from, to, &clean, group) && had_preedit {
		doc.mark_layout(node);
		touched(doc, node, false);
	}
}

/// Updates IME marked text (`cursor` = selected byte range inside it); an
/// empty `text` ends the composition.
pub(super) fn compose(
	doc: &mut Document,
	node: NodeId,
	text: String,
	cursor: Option<(usize, usize)>,
) {
	if text.is_empty() {
		if doc.node_mut(node).input.preedit.take().is_some() {
			doc.mark_layout(node);
			touched(doc, node, false);
		}
		return;
	}
	let (from, to) = range(&doc.node(node).input);
	if from != to {
		splice(doc, node, from, to, "", Group::None);
	}
	let cursor = cursor.map(|(a, b)| (textops::floor_char(&text, a), textops::floor_char(&text, b)));
	doc.node_mut(node).input.preedit = Some(Preedit { text, cursor });
	doc.mark_layout(node);
	touched(doc, node, false);
}

/// Moves the caret to `to`, keeping the anchor when extending.
fn move_to(doc: &mut Document, node: NodeId, to: usize, extend: bool) -> bool {
	let anchor = if extend {
		doc.node(node).input.anchor
	} else {
		to
	};
	select(doc, node, to, anchor);
	true
}

/// Deletes `from..to` (the selection instead, when there is one, as its own
/// undo step). `group` coalesces consecutive single-grapheme deletes in one
/// direction; word and line deletes pass [`Group::None`].
fn delete(doc: &mut Document, node: NodeId, from: usize, to: usize, group: Group) -> bool {
	let (start, end) = range(&doc.node(node).input);
	if start == end {
		splice(doc, node, from, to, "", group);
	} else {
		splice(doc, node, start, end, "", Group::None);
	}
	true
}

/// Selects the whole value.
pub(super) fn select_all(doc: &mut Document, node: NodeId) {
	let len = doc.node(node).input.value.len();
	select(doc, node, len, 0);
}

/// Copies the selection into [`super::InputState::copied`].
fn copy(doc: &mut Document, node: NodeId) -> bool {
	let input = &doc.node(node).input;
	let (start, end) = range(input);
	if start == end {
		return false;
	}
	let text = input.value[start..end].to_owned();
	doc.input.copied = Some(text);
	true
}

/// Restores the previous (or undone, for `redo`) state.
fn undo(doc: &mut Document, node: NodeId, redo: bool) {
	let input = &mut doc.node_mut(node).input;
	let Some(history) = input.history.as_deref_mut() else {
		return;
	};
	let (from, to) = if redo {
		(&mut history.redo, &mut history.undo)
	} else {
		(&mut history.undo, &mut history.redo)
	};
	let Some(snapshot) = from.pop() else {
		return;
	};
	to.push(Snapshot {
		value:  std::mem::replace(&mut input.value, snapshot.value),
		caret:  input.caret,
		anchor: input.anchor,
	});
	history.group = Group::None;
	input.caret = snapshot.caret;
	input.anchor = snapshot.anchor;
	input.preedit = None;
	touched(doc, node, true);
}

/// Runs an editing command on field `node`; returns whether it was consumed.
pub(super) fn command(doc: &mut Document, node: NodeId, command: EditCommand) -> bool {
	use EditCommand::*;
	let input = &doc.node(node).input;
	if input.preedit.is_some() {
		return false;
	}
	let value = input.value.as_str();
	let (start, end) = range(input);
	let collapsed = start == end;
	let caret = input.caret;
	let len = value.len();
	match command {
		MoveLeft { extend } => {
			let to = if extend || collapsed {
				textops::prev_grapheme(value, caret)
			} else {
				start
			};
			move_to(doc, node, to, extend)
		},
		MoveRight { extend } => {
			let to = if extend || collapsed {
				textops::next_grapheme(value, caret)
			} else {
				end
			};
			move_to(doc, node, to, extend)
		},
		MoveWordLeft { extend } => {
			let to = textops::word_left(value, if extend || collapsed { caret } else { start });
			move_to(doc, node, to, extend)
		},
		MoveWordRight { extend } => {
			let to = textops::word_right(value, if extend || collapsed { caret } else { end });
			move_to(doc, node, to, extend)
		},
		MoveLineStart { extend } => move_to(doc, node, 0, extend),
		MoveLineEnd { extend } => move_to(doc, node, len, extend),
		DeleteBackward => {
			let from = textops::prev_grapheme(value, caret);
			delete(doc, node, from, caret, Group::DeletingBackward)
		},
		DeleteForward => {
			let to = textops::next_grapheme(value, caret);
			delete(doc, node, caret, to, Group::DeletingForward)
		},
		DeleteWordBackward => {
			let from = textops::word_left(value, caret);
			delete(doc, node, from, caret, Group::None)
		},
		DeleteWordForward => {
			let to = textops::word_right(value, caret);
			delete(doc, node, caret, to, Group::None)
		},
		DeleteToLineStart => delete(doc, node, 0, caret, Group::None),
		SelectAll => {
			select_all(doc, node);
			true
		},
		Copy => copy(doc, node),
		Cut => {
			if copy(doc, node) {
				splice(doc, node, start, end, "", Group::None);
			}
			true
		},
		Undo => {
			undo(doc, node, false);
			true
		},
		Redo => {
			undo(doc, node, true);
			true
		},
		// Paste arrives as `InputEvent::Paste`; newline, tab and cancel are the
		// app's (KeyDown handlers) or focus navigation's business.
		Paste | InsertNewline | InsertTab | Cancel => false,
	}
}

/// The value offset under viewport point `pos` (`None` while composing or
/// before layout).
fn offset_at(doc: &Document, node: NodeId, pos: [f32; 2]) -> Option<usize> {
	let n = doc.node(node);
	let input = &n.input;
	if input.preedit.is_some() {
		return None;
	}
	if input.value.is_empty() {
		return Some(0);
	}
	let inline = n.layout.inline.as_ref()?;
	let [x, y] = paint::to_local(doc, node, pos[0], pos[1])?;
	let (_, offset) = inline
		.paragraph
		.hit(x - inline.origin[0] + input.scroll_x, y - inline.origin[1]);
	Some(textops::snap(&input.value, offset))
}

/// Primary press in focused field `node`: places the caret (1 click, shift
/// extends), selects a word (2) or everything (3+). Returns the drag that
/// extends the selection.
pub(super) fn pointer_down(
	doc: &mut Document,
	node: NodeId,
	pos: [f32; 2],
	clicks: u32,
	extend: bool,
) -> Option<Drag> {
	let offset = offset_at(doc, node, pos)?;
	let input = &doc.node(node).input;
	let (caret, anchor, unit, origin) = match clicks {
		0 | 1 => {
			let anchor = if extend { input.anchor } else { offset };
			(offset, anchor, Unit::Char, (anchor, anchor))
		},
		2 => {
			let (a, b) = textops::word_at(&input.value, offset);
			(b, a, Unit::Word, (a, b))
		},
		_ => (input.value.len(), 0, Unit::Paragraph, (0, input.value.len())),
	};
	select(doc, node, caret, anchor);
	Some(Drag::Field { node, unit, origin })
}

/// Pointer moved to `pos` while selecting in field `node`.
pub(super) fn drag(
	doc: &mut Document,
	node: NodeId,
	unit: Unit,
	origin: (usize, usize),
	pos: [f32; 2],
) {
	if !is_field(doc, node) {
		return;
	}
	let Some(offset) = offset_at(doc, node, pos) else {
		return;
	};
	let value = &doc.node(node).input.value;
	let (caret, anchor) = match unit {
		Unit::Char => (offset, origin.0),
		Unit::Word => {
			let (a, b) = textops::word_at(value, offset);
			if a < origin.0 {
				(a, origin.1)
			} else {
				(b.max(origin.1), origin.0)
			}
		},
		Unit::Paragraph => return,
	};
	select(doc, node, caret, anchor);
}

/// Field `node` gained focus.
pub(super) fn focused(doc: &mut Document, node: NodeId) {
	doc.node_mut(node).input.caret_epoch = doc.now;
	doc.input.reveal = true;
	doc.mark_paint(node);
}

/// Field `node` lost focus: composition ends, text scrolls back to the start.
pub(super) fn blurred(doc: &mut Document, node: NodeId) {
	let input = &mut doc.node_mut(node).input;
	let had_preedit = input.preedit.take().is_some();
	input.scroll_x = 0.0;
	if had_preedit {
		doc.mark_layout(node);
	}
	doc.mark_paint(node);
}

/// Keeps the caret of focused field `node` inside its content box (adjusting
/// `scroll_x`) and publishes its viewport rect as
/// [`super::InputState::caret`].
pub(super) fn reveal(doc: &mut Document, node: NodeId) {
	let n = doc.node(node);
	let Some(inline) = n.layout.inline.as_ref() else {
		doc.input.caret = None;
		return;
	};
	let input = &n.input;
	let l = &n.layout;
	let width = (l.width - l.border[1] - l.border[3] - l.padding[1] - l.padding[3]).max(0.0);
	let placeholder = input.value.is_empty() && input.preedit.is_none();
	let (x, y, h) = inline
		.paragraph
		.caret(0, if placeholder { 0 } else { display_caret(input) });
	let text_width = if placeholder {
		0.0
	} else {
		inline.paragraph.width
	};
	let mut scroll = input.scroll_x;
	if x - scroll > width - CARET_WIDTH {
		scroll = x - width + CARET_WIDTH;
	}
	if x < scroll {
		scroll = x;
	}
	scroll = scroll.clamp(0.0, (text_width + CARET_WIDTH - width).max(0.0));
	let origin = inline.origin;
	let old = input.scroll_x;
	let rect = paint::client_rect(doc, node);
	doc.input.caret =
		Some([rect.x + origin[0] + x - scroll, rect.y + origin[1] + y, CARET_WIDTH, h]);
	if scroll != old {
		doc.node_mut(node).input.scroll_x = scroll;
		doc.mark_paint(node);
	}
}

impl Document {
	/// The value of `<input>` `node` (DOM `input.value`).
	pub fn input_value(&self, node: NodeId) -> &str {
		&self.node(node).input.value
	}

	/// Sets the value of `<input>` `node` (DOM `input.value = …`): the caret
	/// moves to the end, composition and undo history are dropped, no `Input`
	/// event fires.
	pub fn set_input_value(&mut self, node: NodeId, value: &str) {
		let now = self.now;
		let input = &mut self.node_mut(node).input;
		if input.value == value && input.preedit.is_none() {
			return;
		}
		value.clone_into(&mut input.value);
		input.caret = value.len();
		input.anchor = input.caret;
		input.preedit = None;
		input.history = None;
		input.caret_epoch = now;
		self.mark_layout(node);
		self.input.reveal = true;
	}
}
