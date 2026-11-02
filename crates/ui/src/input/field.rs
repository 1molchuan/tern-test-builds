//! Text fields (`<input>`, `<textarea>`): editing at grapheme boundaries,
//! word and line motion, IME composition, clipboard, undo, pointer selection
//! and keeping the caret in view.
//!
//! Layout shapes the field's `value` with the preedit spliced in at `caret`
//! into `node.layout.inline` (span 0, positions relative to the border box).
//! An input's value is one unwrapped line this module scrolls horizontally
//! via `scroll_x`. A textarea's value keeps its line breaks and wraps at the
//! content width; the textarea is a scroll container whose offset this
//! module moves to keep the caret in view, and whose caret moves by visual
//! line (Up/Down keep a goal x, Home/End go to the logical ends of the
//! visual line).
//!
//! Atoms ([`Document::insert_input_atom`]) are runs of the value edited as
//! one unit: the caret steps over them, a selection takes them in whole, a
//! deletion that reaches into one removes all of it, and an edit that splits
//! one turns it into plain text. Each belongs to a custom highlight its
//! field's `::highlight(name)` rules paint.
//!
//! The `dir` attribute (`rtl`, `ltr`, `auto`) sets the base direction. A
//! bidirectional value (right-to-left base or right-to-left text) lays out
//! by UAX #9; Left/Right then move the caret visually and word moves follow
//! the reading direction.

use std::{any::Any, borrow::Cow, fmt, ops::Range};

use stencil_textbuf::segment;

use super::{Drag, EditCommand, EventKind, FieldState, Preedit, Unit, dispatch::queue, spelling};
use crate::{Document, NodeId, Tag, css::HighlightName, paint, text::Paragraph};

/// An atom of a text field's value ([`Document::insert_input_atom`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputAtom {
	/// Its bytes of the value.
	pub range:     Range<usize>,
	/// The custom highlight it paints in (the field's `::highlight(name)`).
	pub highlight: HighlightName,
}

/// Caret width in CSS px.
pub(super) const CARET_WIDTH: f32 = 1.0;

/// A field state saved for undo.
#[derive(Clone, Debug, Default)]
struct Snapshot {
	/// Value.
	value:    String,
	/// Caret byte offset.
	caret:    usize,
	/// Anchor byte offset.
	anchor: usize,
	/// Atoms.
	atoms:  Vec<InputAtom>,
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

/// Whether `node` is a live text field (`<input>` / `<textarea>`).
pub(super) fn is_field(doc: &Document, node: NodeId) -> bool {
	doc.contains(node) && doc.node(node).tag().is_some_and(Tag::is_text_field)
}

/// Whether field `node` is a `<textarea>`.
fn is_textarea(doc: &Document, node: NodeId) -> bool {
	doc.node(node).tag() == Some(Tag::Textarea)
}

/// `text` as field content: a textarea's line breaks normalized to `\n`, an
/// input's stripped (like a browser's single-line field).
fn clean(textarea: bool, text: &str) -> Cow<'_, str> {
	if textarea {
		if text.contains('\r') {
			Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
		} else {
			Cow::Borrowed(text)
		}
	} else if text.contains(['\r', '\n']) {
		Cow::Owned(text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect())
	} else {
		Cow::Borrowed(text)
	}
}

/// The selected byte range, ordered.
const fn range(input: &FieldState) -> (usize, usize) {
	if input.caret < input.anchor {
		(input.caret, input.anchor)
	} else {
		(input.anchor, input.caret)
	}
}

/// The caret offset in the displayed text (value with preedit spliced in).
fn display_caret(input: &FieldState) -> usize {
	input.caret
		+ input
			.preedit
			.as_ref()
			.map_or_default(|p| p.cursor.map_or(p.text.len(), |c| c.1))
}

/// Restarts the blink, schedules caret reveal and invalidates the field.
fn touched(doc: &mut Document, node: NodeId, value_changed: bool) {
	let now = doc.now;
	let input = doc.node_mut(node).input.field_mut();
	input.caret_epoch = now;
	if value_changed {
		input.generation = input.generation.wrapping_add(1);
		doc.mark_layout(node);
		queue(doc, EventKind::Input, node);
	} else {
		doc.mark_paint(node);
	}
	doc.input.reveal = true;
}

/// `at` moved out of the atom of `atoms` it falls strictly inside, if any:
/// to the atom's end when `forward`, else to its start.
fn outside(atoms: &[InputAtom], at: usize, forward: bool) -> usize {
	atoms
		.iter()
		.map(|a| &a.range)
		.find(|a| a.start < at && at < a.end)
		.map_or(at, |a| if forward { a.end } else { a.start })
}

/// Moves caret and anchor (no value change). The caret steps over an atom
/// the way it is going; an anchor inside one takes in all of it.
pub(super) fn select(doc: &mut Document, node: NodeId, caret: usize, anchor: usize) {
	let input = doc.node_mut(node).input.field_mut();
	if let Some(history) = &mut input.history {
		history.group = Group::None;
	}
	let (caret, anchor) = match input.behavior.as_deref() {
		None => (caret, anchor),
		Some(behavior) => {
			let snapped = behavior.snap(&input.value, caret, caret >= input.caret);
			let anchor = if anchor == caret {
				snapped
			} else {
				behavior.snap(&input.value, anchor, anchor > caret)
			};
			(snapped, anchor)
		},
	};
	input.goal_x = None;
	if input.caret == caret && input.anchor == anchor {
		return;
	}
	spelling::caret_moving(doc, node, caret, anchor);
	let input = doc.node_mut(node).input.field_mut();
	input.caret = caret;
	input.anchor = anchor;
	touched(doc, node, false);
}

/// Saves the current state for undo unless it continues the last edit group,
/// keeping at most `limit` steps ([`crate::InputTuning::undo_limit`]).
fn record(input: &mut FieldState, group: Group, limit: usize) {
	let snapshot = Snapshot {
		value:  input.value.clone(),
		caret:  input.caret,
		anchor: input.anchor,
		atoms:  input.atoms.clone(),
	};
	let history = input.history.get_or_insert_default();
	history.redo.clear();
	if group != Group::None && history.group == group {
		return;
	}
	history.group = group;
	// Room for the new step (all the steps over a limit lowered since).
	let excess = (history.undo.len() + 1).saturating_sub(limit);
	history.undo.drain(..excess.min(history.undo.len()));
	history.undo.push(snapshot);
}

/// Replaces bytes `from..to` with `text`, collapsing the caret after it. A
/// range reaching into an atom grows to take all of it; atoms after the
/// edit move with their text, and one it splits becomes plain text.
fn splice(
	doc: &mut Document,
	node: NodeId,
	mut from: usize,
	mut to: usize,
	text: &str,
	group: Group,
) -> bool {
	let limit = doc.host.tuning.undo_limit;
	let input = doc.node_mut(node).input.field_mut();
	if from < to
		&& let Some(behavior) = input.behavior.as_deref()
	{
		Range { start: from, end: to } = behavior.widen(&input.value, from..to);
	}
	if from == to && text.is_empty() {
		return false;
	}
	record(input, group, limit);
	input.value.replace_range(from..to, text);
	if let Some(behavior) = input.behavior.as_deref_mut() {
		behavior.edited(from, to, text.len());
	}
	input.caret = from + text.len();
	input.anchor = input.caret;
	input.goal_x = None;
	let typing = matches!(group, Group::Typing | Group::DeletingBackward | Group::DeletingForward);
	spelling::edited(doc, node, from, to, text, typing);
	touched(doc, node, true);
	true
}

/// Replaces bytes `from..to` with `text` (see [`clean`] for line breaks) as
/// its own undo step, with the caret after it.
pub(super) fn replace(doc: &mut Document, node: NodeId, from: usize, to: usize, text: &str) {
	let text = clean(is_textarea(doc, node), text);
	splice(doc, node, from, to, &text, Group::None);
}

/// Inserts committed or pasted text over the selection (see [`clean`] for
/// line breaks) and ends any composition.
pub(super) fn insert(doc: &mut Document, node: NodeId, text: &str, group: Group) {
	let text = clean(is_textarea(doc, node), text);
	let had_preedit = doc
		.node_mut(node)
		.input
		.field_mut()
		.preedit
		.take()
		.is_some();
	let (from, to) = range(doc.node(node).input.field());
	if !splice(doc, node, from, to, &text, group) && had_preedit {
		doc.mark_layout(node);
		touched(doc, node, false);
	}
}

/// Typed text in overwrite mode: at a collapsed caret it replaces as many
/// graphemes after the caret as `text` holds, stopping at a line break
/// (an editor's Insert-key mode); a selection or composition is replaced
/// as by [`insert`].
pub(super) fn overwrite(doc: &mut Document, node: NodeId, text: &str) {
	let input = doc.node(node).input.field();
	let (from, to) = range(input);
	if from != to || input.preedit.is_some() {
		insert(doc, node, text, Group::Typing);
		return;
	}
	let text = clean(is_textarea(doc, node), text);
	let value = &input.value;
	let mut end = from;
	let mut at = 0;
	while at < text.len() && end < value.len() && !value[end..].starts_with(['\n', '\r']) {
		at = segment::next_grapheme(&*text, at);
		end = segment::next_grapheme(value, end);
	}
	splice(doc, node, from, end, &text, Group::Typing);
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
		if doc
			.node_mut(node)
			.input
			.field_mut()
			.preedit
			.take()
			.is_some()
		{
			doc.mark_layout(node);
			touched(doc, node, false);
		}
		return;
	}
	let (from, to) = range(doc.node(node).input.field());
	if from != to {
		splice(doc, node, from, to, "", Group::None);
	}
	let cursor = cursor.map(|(a, b)| (segment::floor_char(&text, a), segment::floor_char(&text, b)));
	doc.node_mut(node).input.field_mut().preedit = Some(Preedit { text, cursor });
	doc.mark_layout(node);
	touched(doc, node, false);
}

/// Moves the caret to `to`, keeping the anchor when extending.
fn move_to(doc: &mut Document, node: NodeId, to: usize, extend: bool) -> bool {
	let anchor = if extend {
		doc.node(node).input.field().anchor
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
	let (start, end) = range(doc.node(node).input.field());
	if start == end {
		splice(doc, node, from, to, "", group);
	} else {
		splice(doc, node, start, end, "", Group::None);
	}
	true
}

/// Selects the whole value.
pub(super) fn select_all(doc: &mut Document, node: NodeId) {
	let len = doc.node(node).input.field().value.len();
	select(doc, node, len, 0);
}

/// Puts the selection on the clipboard ([`Document::copy`]).
fn copy(doc: &mut Document, node: NodeId) -> bool {
	let input = doc.node(node).input.field();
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
	let input = doc.node_mut(node).input.field_mut();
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
		atoms:  std::mem::replace(&mut input.atoms, snapshot.atoms),
	});
	if let Some(behavior) = input.behavior.as_deref_mut() {
		behavior.restore(snapshot.behavior);
	}
	history.group = Group::None;
	input.caret = snapshot.caret;
	input.anchor = snapshot.anchor;
	input.preedit = None;
	spelling::replaced(doc, node);
	touched(doc, node, true);
}

/// Index of the line of `para` at paragraph y `y` (the last one below all
/// lines).
fn line_at(para: &Paragraph, y: f32) -> usize {
	para
		.lines
		.iter()
		.position(|l| y < l.y + l.height)
		.unwrap_or_else(|| para.lines.len().saturating_sub(1))
}

/// First value offset on line `line` of `para` (its logical start).
fn line_start(para: &Paragraph, value: &str, line: usize) -> usize {
	if para.is_bidi() {
		// The logical start is not at a visual end.
		let start = para.line_bounds(line).map_or_default(|(start, _)| start.1);
		return segment::snap(value, start);
	}
	let l = &para.lines[line];
	segment::snap(value, para.hit(f32::NEG_INFINITY, l.y + l.height * 0.5).1)
}

/// Last caret offset on line `line` of `para` (its logical end, kept on the
/// line).
fn line_end(para: &Paragraph, value: &str, line: usize) -> usize {
	if para.is_bidi() {
		let end = para.line_bounds(line).map_or(value.len(), |(_, end)| end.1);
		return keep_on_line(para, value, line, segment::snap(value, end));
	}
	hit_line(para, value, line, f32::INFINITY)
}

/// `offset`, hit on line `line`, kept on that line: the end of a soft-wrapped
/// line is also the start of the next, where the caret would show, so it
/// steps back before the last grapheme (the hanging space).
fn keep_on_line(para: &Paragraph, value: &str, line: usize, offset: usize) -> usize {
	if line + 1 < para.lines.len() {
		let next = line_start(para, value, line + 1);
		if offset >= next && next > line_start(para, value, line) {
			return segment::prev_grapheme(value, next);
		}
	}
	offset
}

/// The value offset nearest paragraph x `x` on line `line` of `para`.
fn hit_line(para: &Paragraph, value: &str, line: usize, x: f32) -> usize {
	let l = &para.lines[line];
	let offset = segment::snap(value, para.hit(x, l.y + l.height * 0.5).1);
	keep_on_line(para, value, line, offset)
}

/// The laid-out value of textarea `node` (`None` before layout, and while
/// it is empty: the paragraph then shows the placeholder).
fn value_paragraph(doc: &Document, node: NodeId) -> Option<&Paragraph> {
	let n = doc.node(node);
	let para = &n.layout.inline.as_ref()?.paragraph;
	(!n.input.field().value.is_empty() && !para.lines.is_empty()).then_some(para)
}

/// The visual line of textarea `node` holding offset `at`, as a value range
/// (Home / End targets); the whole value before layout.
fn visual_line(doc: &Document, node: NodeId, at: usize) -> (usize, usize) {
	let value = doc.node(node).input.field().value.as_str();
	let Some(para) = value_paragraph(doc, node) else {
		return (0, value.len());
	};
	let line = line_at(para, para.caret(0, at).1);
	(line_start(para, value, line), line_end(para, value, line))
}

/// Whether field `node` shows a bidirectional value (a right-to-left `dir`
/// or right-to-left text), its layout brought up to date first: `Some` with
/// whether its base direction is right to left. Plain values skip the
/// flush.
fn bidi_layout(doc: &mut Document, node: NodeId) -> Option<bool> {
	if !value_paragraph(doc, node).is_some_and(Paragraph::is_bidi) {
		return None;
	}
	doc.flush();
	value_paragraph(doc, node)
		.filter(|para| para.is_bidi())
		.map(Paragraph::is_rtl)
}

/// The value offset visually next to `from` in bidirectional field `node`
/// (`right`: to its right, across lines in reading order); `from` at the
/// value's visual ends.
fn visual_step(doc: &Document, node: NodeId, from: usize, right: bool) -> usize {
	let value = doc.node(node).input.field().value.as_str();
	value_paragraph(doc, node)
		.and_then(|para| para.visual_step(0, from, right))
		.map_or(from, |(_, to)| segment::snap(value, to))
}

/// Where Up (`down == false`) / Down moves the caret of textarea `node` from
/// offset `from`, and the paragraph x it aims for (the goal of consecutive
/// vertical moves). Past the first / last line it goes to the value's start
/// / end.
fn vertical(doc: &Document, node: NodeId, from: usize, down: bool) -> (usize, Option<f32>) {
	let input = doc.node(node).input.field();
	let value = input.value.as_str();
	let edge = if down { value.len() } else { 0 };
	let Some(para) = value_paragraph(doc, node) else {
		return (edge, None);
	};
	let (x, y, _) = para.caret(0, from);
	let goal = input.goal_x.unwrap_or(x);
	let line = line_at(para, y);
	let target = if down {
		Some(line + 1).filter(|&l| l < para.lines.len())
	} else {
		line.checked_sub(1)
	};
	let to = target.map_or(edge, |line| hit_line(para, value, line, goal));
	(to, Some(goal))
}

/// Runs an editing command on field `node`; returns whether it was consumed.
pub(super) fn command(doc: &mut Document, node: NodeId, command: EditCommand) -> bool {
	use EditCommand::*;
	let textarea = is_textarea(doc, node);
	if textarea
		&& matches!(
			command,
			MoveUp { .. }
				| MoveDown { .. }
				| MoveLineStart { .. }
				| MoveLineEnd { .. }
				| DeleteToLineStart
				| DeleteToLineEnd
		) {
		// Visual lines come from the current layout.
		doc.flush();
	}
	// Bidirectional values move the caret visually: Left / Right by what is
	// on screen, words in reading order.
	let bidi = if matches!(
		command,
		MoveLeft { .. } | MoveRight { .. } | MoveWordLeft { .. } | MoveWordRight { .. }
	) {
		bidi_layout(doc, node)
	} else {
		None
	};
	let input = doc.node(node).input.field();
	if input.preedit.is_some() {
		return false;
	}
	let value = input.value.as_str();
	let (start, end) = range(input);
	let collapsed = start == end;
	let caret = input.caret;
	let len = value.len();
	match command {
		MoveLeft { extend } | MoveRight { extend } if bidi.is_some() => {
			let (right, rtl) = (matches!(command, MoveRight { .. }), bidi == Some(true));
			let to = if extend || collapsed {
				visual_step(doc, node, caret, right)
			} else if right == rtl {
				// The selection's visually left / right end, by base direction.
				start
			} else {
				end
			};
			move_to(doc, node, to, extend)
		},
		MoveWordLeft { extend } if bidi == Some(true) => {
			let to = segment::word_right(value, if extend || collapsed { caret } else { end });
			move_to(doc, node, to, extend)
		},
		MoveWordRight { extend } if bidi == Some(true) => {
			let to = segment::word_left(value, if extend || collapsed { caret } else { start });
			move_to(doc, node, to, extend)
		},
		MoveLeft { extend } => {
			let to = if extend || collapsed {
				segment::prev_grapheme(value, caret)
			} else {
				start
			};
			move_to(doc, node, to, extend)
		},
		MoveRight { extend } => {
			let to = if extend || collapsed {
				segment::next_grapheme(value, caret)
			} else {
				end
			};
			move_to(doc, node, to, extend)
		},
		MoveWordLeft { extend } => {
			let to = segment::word_left(value, if extend || collapsed { caret } else { start });
			move_to(doc, node, to, extend)
		},
		MoveWordRight { extend } => {
			let to = segment::word_right(value, if extend || collapsed { caret } else { end });
			move_to(doc, node, to, extend)
		},
		MoveLineStart { extend } if textarea => {
			let (to, _) = visual_line(doc, node, if extend || collapsed { caret } else { start });
			move_to(doc, node, to, extend)
		},
		MoveLineEnd { extend } if textarea => {
			let (_, to) = visual_line(doc, node, if extend || collapsed { caret } else { end });
			move_to(doc, node, to, extend)
		},
		MoveUp { extend } | MoveDown { extend } if textarea => {
			let down = matches!(command, MoveDown { .. });
			let from = match (extend || collapsed, down) {
				(true, _) => caret,
				(false, true) => end,
				(false, false) => start,
			};
			let (to, goal) = vertical(doc, node, from, down);
			move_to(doc, node, to, extend);
			doc.node_mut(node).input.field_mut().goal_x = goal;
			true
		},
		// A textarea pages to its value's ends.
		PageUp { extend } if textarea => move_to(doc, node, 0, extend),
		PageDown { extend } if textarea => move_to(doc, node, len, extend),
		// Document moves go to the value's ends, and so do an input's line and
		// vertical moves (like `NSTextField`).
		MoveLineStart { extend } | MoveUp { extend } | MoveDocStart { extend } => {
			move_to(doc, node, 0, extend)
		},
		MoveLineEnd { extend } | MoveDown { extend } | MoveDocEnd { extend } => {
			move_to(doc, node, len, extend)
		},
		DeleteBackward => {
			let from = segment::prev_grapheme(value, caret);
			delete(doc, node, from, caret, Group::DeletingBackward)
		},
		DeleteForward => {
			let to = segment::next_grapheme(value, caret);
			delete(doc, node, caret, to, Group::DeletingForward)
		},
		DeleteWordBackward => {
			let from = segment::word_left(value, caret);
			delete(doc, node, from, caret, Group::None)
		},
		DeleteWordForward => {
			let to = segment::word_right(value, caret);
			delete(doc, node, caret, to, Group::None)
		},
		DeleteToLineStart if textarea => {
			// At a line start it joins the line to the previous one.
			let (from, _) = visual_line(doc, node, caret);
			let from = if from == caret {
				segment::prev_grapheme(value, caret)
			} else {
				from
			};
			delete(doc, node, from, caret, Group::None)
		},
		DeleteToLineStart => delete(doc, node, 0, caret, Group::None),
		DeleteToLineEnd if textarea => {
			// At a line end it joins the next line to it.
			let (_, to) = visual_line(doc, node, caret);
			let to = if to == caret {
				segment::next_grapheme(value, caret)
			} else {
				to
			};
			delete(doc, node, caret, to, Group::None)
		},
		DeleteToLineEnd => delete(doc, node, caret, len, Group::None),
		InsertNewline if textarea => {
			insert(doc, node, "\n", Group::Typing);
			true
		},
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
		// Paste arrives as `InputEvent::Paste`; an input's newline, tab and
		// cancel are the app's (KeyDown handlers) or focus navigation's
		// business; an input has no pages (like `NSTextField`), a field
		// scrolls only with its caret, and the kill buffer is the code
		// view's.
		Paste
		| Yank
		| InsertNewline
		| InsertTab
		| Cancel
		| PageUp { .. }
		| PageDown { .. }
		| ScrollToStart
		| ScrollToEnd => false,
	}
}

/// The value offset under viewport point `pos` (`None` while composing or
/// before layout).
pub(super) fn offset_at(doc: &Document, node: NodeId, pos: [f32; 2]) -> Option<usize> {
	let n = doc.node(node);
	let input = n.input.field();
	if input.preedit.is_some() {
		return None;
	}
	if input.value.is_empty() {
		return Some(0);
	}
	let inline = n.layout.inline.as_ref()?;
	let para = &inline.paragraph;
	let [x, y] = paint::to_local(doc, node, pos[0], pos[1])?;
	let textarea = n.tag() == Some(Tag::Textarea);
	let scroll = if textarea {
		n.scroll
	} else {
		[n.input.scroll_x, 0.0]
	};
	let (x, y) = (x - inline.origin[0] + scroll[0], y - inline.origin[1] + scroll[1]);
	let offset = segment::snap(&input.value, para.hit(x, y).1);
	if textarea && !para.lines.is_empty() {
		return Some(keep_on_line(para, &input.value, line_at(para, y), offset));
	}
	Some(offset)
}

/// The range a double (`Unit::Word`) or triple (`Unit::Paragraph`) click at
/// `offset` selects: a word; a textarea's line between line breaks, an
/// input's whole value.
fn unit_at(doc: &Document, node: NodeId, unit: Unit, offset: usize) -> (usize, usize) {
	let value = doc.node(node).input.field().value.as_str();
	match unit {
		Unit::Char => (offset, offset),
		Unit::Word => segment::word_at(value, offset),
		Unit::Paragraph if is_textarea(doc, node) => segment::line_at(value, offset),
		Unit::Paragraph => (0, value.len()),
	}
}

/// Primary press in focused field `node`: places the caret (1 click, shift
/// extends), selects a word (2) or a paragraph (3+: a textarea's line, an
/// input's value). Returns the drag that extends the selection.
pub(super) fn pointer_down(
	doc: &mut Document,
	node: NodeId,
	pos: [f32; 2],
	clicks: u32,
	extend: bool,
) -> Option<Drag> {
	let offset = offset_at(doc, node, pos)?;
	let input = doc.node(node).input.field();
	let (caret, anchor, unit, origin) = match clicks {
		0 | 1 => {
			let anchor = if extend { input.anchor } else { offset };
			(offset, anchor, Unit::Char, (anchor, anchor))
		},
		clicks => {
			let unit = if clicks == 2 {
				Unit::Word
			} else {
				Unit::Paragraph
			};
			let (a, b) = unit_at(doc, node, unit, offset);
			(b, a, unit, (a, b))
		},
	};
	select(doc, node, caret, anchor);
	Some(Drag::Field { node, unit, origin })
}

/// A touch's long press selects the word at viewport point `pos` in field
/// `node`. Returns its byte range (the drag's origin); `None` while
/// composing or before layout.
pub(super) fn select_word(
	doc: &mut Document,
	node: NodeId,
	pos: [f32; 2],
) -> Option<(usize, usize)> {
	let offset = offset_at(doc, node, pos)?;
	let (a, b) = unit_at(doc, node, Unit::Word, offset);
	select(doc, node, b, a);
	Some((a, b))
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
	let (caret, anchor) = match unit {
		Unit::Char => (offset, origin.0),
		// An input's paragraph is its whole value: nothing to extend.
		Unit::Paragraph if !is_textarea(doc, node) => return,
		Unit::Word | Unit::Paragraph => {
			let (a, b) = unit_at(doc, node, unit, offset);
			if a < origin.0 {
				(a, origin.1)
			} else {
				(b.max(origin.1), origin.0)
			}
		},
	};
	select(doc, node, caret, anchor);
}

/// Field `node` gained focus (it is spell-checked from now on).
pub(super) fn focused(doc: &mut Document, node: NodeId) {
	doc.node_mut(node).input.field_mut().caret_epoch = doc.now;
	doc.input.reveal = true;
	doc.mark_paint(node);
	spelling::focused(doc, node);
}

/// Field `node` lost focus: composition ends, an input's text scrolls back to
/// the start.
pub(super) fn blurred(doc: &mut Document, node: NodeId) {
	let input = &mut doc.node_mut(node).input;
	let had_preedit = input
		.field
		.as_mut()
		.is_some_and(|f| f.preedit.take().is_some());
	input.scroll_x = 0.0;
	if had_preedit {
		doc.mark_layout(node);
	}
	doc.mark_paint(node);
	spelling::blurred(doc, node);
}

/// Keeps the caret of focused field `node` inside its content box and
/// publishes its viewport rect as [`super::InputState::caret`]. An input
/// always follows its caret (adjusting `scroll_x`); a textarea scrolls to it
/// only when `follow` (the caret moved or the value changed), so wheel
/// scrolling away from the caret sticks.
pub(super) fn reveal(doc: &mut Document, node: NodeId, follow: bool) {
	if is_textarea(doc, node) {
		reveal_textarea(doc, node, follow);
		return;
	}
	let n = doc.node(node);
	let Some(inline) = n.layout.inline.as_ref() else {
		doc.input.caret = None;
		return;
	};
	let input = n.input.field();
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
	let mut scroll = n.input.scroll_x;
	if x - scroll > width - CARET_WIDTH {
		scroll = x - width + CARET_WIDTH;
	}
	if x < scroll {
		scroll = x;
	}
	scroll = scroll.clamp(0.0, (text_width + CARET_WIDTH - width).max(0.0));
	let origin = inline.origin;
	let old = n.input.scroll_x;
	let rect = doc.rect_now(node);
	doc.input.caret =
		Some([rect.x + origin[0] + x - scroll, rect.y + origin[1] + y, CARET_WIDTH, h]);
	if scroll != old {
		doc.node_mut(node).input.scroll_x = scroll;
		doc.mark_paint(node);
	}
}

/// The scroll offset on one axis that shows the span `start..end` in a view
/// of `size` scrolled to `current`, moving as little as possible (the start
/// wins when the span does not fit).
fn follow_axis(start: f32, end: f32, size: f32, current: f32) -> f32 {
	let mut scroll = current;
	if end - scroll > size {
		scroll = end - size;
	}
	if start < scroll {
		scroll = start;
	}
	scroll
}

/// [`reveal`] for textarea `node`: scrolls the box (when `follow`) so the
/// caret line and the padding around it are visible, queueing a Scroll
/// event when it moved.
fn reveal_textarea(doc: &mut Document, node: NodeId, follow: bool) {
	let n = doc.node(node);
	let Some(inline) = n.layout.inline.as_ref() else {
		doc.input.caret = None;
		return;
	};
	let input = n.input.field();
	let l = &n.layout;
	let placeholder = input.value.is_empty() && input.preedit.is_none();
	let (x, y, h) = inline
		.paragraph
		.caret(0, if placeholder { 0 } else { display_caret(input) });
	let origin = inline.origin;
	let old = n.scroll;
	let mut scroll = old;
	if follow {
		// The caret in padding-box coordinates, padded like the content.
		let left = origin[0] - l.border[3] + x;
		let top = origin[1] - l.border[0] + y;
		let (pad, client, max) = (l.padding, doc.client_size(node), doc.max_scroll(node));
		scroll = [
			follow_axis(left - pad[3], left + CARET_WIDTH + pad[1], client.w, old[0]),
			follow_axis(top - pad[0], top + h + pad[2], client.h, old[1]),
		];
		scroll = [scroll[0].clamp(0.0, max[0]), scroll[1].clamp(0.0, max[1])];
	}
	let rect = doc.rect_now(node);
	doc.input.caret = Some([
		rect.x + origin[0] + x - scroll[0],
		rect.y + origin[1] + y - scroll[1],
		CARET_WIDTH,
		h,
	]);
	if scroll != old {
		doc.set_scroll(node, scroll[0], scroll[1]);
		queue(doc, EventKind::Scroll, node);
	}
}

impl Document {
	/// The value of text field (`<input>` / `<textarea>`) `node` (DOM
	/// `input.value`).
	pub fn input_value(&self, node: NodeId) -> &str {
		&self.node(node).input.field().value
	}

	/// Visual (soft-wrapped) lines textarea `node`'s value takes at its
	/// current width, its layout brought up to date first; 1 while empty.
	pub fn textarea_lines(&mut self, node: NodeId) -> usize {
		self.flush();
		value_paragraph(self, node).map_or(1, |para| para.lines.len().max(1))
	}

	/// Sets the value of text field (`<input>` / `<textarea>`) `node` (DOM
	/// `input.value = …`; a textarea's line breaks are normalized to `\n`):
	/// the caret moves to the end, composition and undo history are dropped,
	/// no `Input` event fires, and known misspellings go.
	pub fn set_input_value(&mut self, node: NodeId, value: &str) {
		let now = self.now;
		let value = if is_textarea(self, node) {
			clean(true, value)
		} else {
			Cow::Borrowed(value)
		};
		let field = self.node(node).input.field();
		if field.value == value && field.preedit.is_none() {
			// Unchanged: a field never edited keeps no state.
			return;
		}
		let input = self.node_mut(node).input.field_mut();
		if let Some(behavior) = input.behavior.as_deref_mut() {
			behavior.edited(0, input.value.len(), value.len());
		}
		(*value).clone_into(&mut input.value);
		input.caret = value.len();
		input.anchor = input.caret;
		input.preedit = None;
		input.history = None;
		input.goal_x = None;
		input.caret_epoch = now;
		input.generation = input.generation.wrapping_add(1);
		spelling::replaced(self, node);
		self.mark_layout(node);
		self.input.reveal = true;
	}

	/// Puts `atom` over the selection of text field `node` (ending any
	/// composition) as one unit, such as a chat field's attachment token: the
	/// caret steps over it, a deletion that reaches into it removes all of
	/// it, and it belongs to custom highlight `highlight`, painting in the
	/// `color` and `background-color` of the field's
	/// `::highlight(<highlight>)` (the field's own text color without one).
	/// A space keeps it apart from the text on either side; the caret lands
	/// after it. One undo step; [`Self::set_input_value`] drops the atoms.
	pub fn insert_input_atom(&mut self, node: NodeId, atom: &str, highlight: &str) {
		let atom = clean(is_textarea(self, node), atom);
		if atom.is_empty() {
			return;
		}
		if self.node_mut(node).input.preedit.take().is_some() {
			self.mark_layout(node);
		}
		let input = &self.node(node).input;
		let (from, to) = range(input);
		let lead = input.value[..from]
			.chars()
			.next_back()
			.is_some_and(|c| !c.is_whitespace());
		let trail = !input.value[to..].starts_with(char::is_whitespace);
		let mut text = String::with_capacity(atom.len() + 2);
		if lead {
			text.push(' ');
		}
		text.push_str(&atom);
		if trail {
			text.push(' ');
		}
		splice(self, node, from, to, &text, Group::None);
		let input = &mut self.node_mut(node).input;
		let end = input.caret - usize::from(trail);
		let start = end - atom.len();
		let at = input.atoms.partition_point(|a| a.range.end <= start);
		let highlight = HighlightName::new(highlight);
		input
			.atoms
			.insert(at, InputAtom { range: start..end, highlight });
	}

	/// The atoms of text field `node` ([`Self::insert_input_atom`]), in
	/// order of their place in its value.
	pub fn input_atoms(&self, node: NodeId) -> &[InputAtom] {
		&self.node(node).input.atoms
	}

	/// Makes typing in text field `node` replace the grapheme after the
	/// caret, never a line break (an editor's overwrite mode, which apps
	/// toggle with Insert), or insert (the default). Pastes and
	/// compositions still insert.
	pub fn set_input_overwrite(&mut self, node: NodeId, on: bool) {
		self.node_mut(node).input.overwrite = on;
	}

	/// Whether typing in text field `node` overwrites
	/// ([`Self::set_input_overwrite`]).
	pub fn input_overwrite(&self, node: NodeId) -> bool {
		self.node(node).input.overwrite
	}

	/// Selects the whole value of text field `node` (DOM `input.select()`).
	pub fn select_input(&mut self, node: NodeId) {
		select_all(self, node);
	}

	/// Selects chars `start..end` of text field `node`'s value, caret at `end`
	/// (DOM `input.setSelectionRange(start, end)` in chars, not UTF-16
	/// units): both clamp to the value's length and a `start` past `end`
	/// collapses to `end`.
	pub fn select_input_range(&mut self, node: NodeId, start: usize, end: usize) {
		let value = &self.node(node).input.field().value;
		let byte = |chars: usize| {
			value
				.char_indices()
				.nth(chars)
				.map_or(value.len(), |(i, _)| i)
		};
		let end = byte(end);
		let start = byte(start).min(end);
		select(self, node, end, start);
	}
}
