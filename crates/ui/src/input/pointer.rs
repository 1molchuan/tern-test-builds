//! Pointer handling: the hovered chain with enter/leave events, `:active`,
//! implicit (and explicit) capture, click and double-click synthesis, press
//! default actions (focus, caret placement, selection), cursor and tooltip.

use std::borrow::Cow;

use super::{
	ChainKind, Cursor, Drag, Event, EventKind, Modifiers, PointerButton, Press, UiOf,
	dispatch::dispatch, field, focus, select, set_chain,
};
use crate::{
	Atom, AttrValue, Document, NodeId, Tag,
	css::{Keyword, Property},
};

/// Details of one pointer event.
#[derive(Clone, Copy, Debug)]
pub(super) struct PointerInput {
	/// Viewport CSS px.
	pub(super) pos:    [f32; 2],
	/// Button pressed or released (primary for moves).
	pub(super) button: PointerButton,
	/// Platform click count (presses only).
	pub(super) clicks: u32,
	/// Modifier keys.
	pub(super) mods:   Modifiers,
}

impl PointerInput {
	/// A pointer move at `pos`.
	pub(super) const fn at(pos: [f32; 2], mods: Modifiers) -> Self {
		Self { pos, button: PointerButton::Primary, clicks: 0, mods }
	}
}

/// A pointer event of `kind` at `target` with `p`'s details.
const fn event(kind: EventKind, target: NodeId, p: &PointerInput) -> Event {
	let mut event = Event::new(kind, target);
	event.x = p.pos[0];
	event.y = p.pos[1];
	event.button = p.button;
	event.clicks = p.clicks;
	event.mods = p.mods;
	event
}

/// Makes `hit` (and its ancestors) the hovered chain: flips `:hover` and
/// fires `PointerLeave` (deepest first) on nodes that left it and
/// `PointerEnter` (outermost first) on nodes that joined it. Returns whether a
/// handler ran.
pub(super) fn hover<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: &PointerInput,
) -> bool {
	let doc: &mut Document = ui_of(app);
	doc.input.hovered = hit;
	let Some((left, entered)) = set_chain(doc, ChainKind::Hover, hit) else {
		return false;
	};
	let mut ran = false;
	for node in left {
		ran |= dispatch(app, ui_of, &mut event(EventKind::PointerLeave, node, p));
	}
	for node in entered {
		ran |= dispatch(app, ui_of, &mut event(EventKind::PointerEnter, node, p));
	}
	ran
}

/// The node pointer moves and the release go to while a button is down.
fn captured(doc: &Document) -> Option<NodeId> {
	doc.input
		.press
		.map(|press| press.capture)
		.filter(|&n| doc.contains(n))
}

/// Button pressed over `hit`.
pub(super) fn down<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: PointerInput,
) -> bool {
	let doc: &mut Document = ui_of(app);
	doc.input.pointer = Some(p.pos);
	let mut ran = hover(app, ui_of, hit, &p);
	let doc: &mut Document = ui_of(app);
	let target = hit.unwrap_or_else(|| doc.root());
	doc.input.press =
		Some(Press { target, capture: target, explicit: false, button: p.button, clicks: p.clicks });
	doc.input.drag = None;
	let primary = p.button == PointerButton::Primary;
	if primary {
		set_chain(doc, ChainKind::Active, hit);
	}
	let mut down = event(EventKind::PointerDown, target, &p);
	ran |= dispatch(app, ui_of, &mut down);
	let doc: &mut Document = ui_of(app);
	if primary && !down.is_prevented() && doc.contains(target) {
		ran |= default_down(doc, target, &p);
	}
	update_cursor(doc, p.pos);
	ran
}

/// Default actions of a primary press: focus the nearest focusable ancestor
/// (or blur), then place the caret in a focused field or start a document
/// selection (or clear it).
fn default_down(doc: &mut Document, target: NodeId, p: &PointerInput) -> bool {
	let focus_target = std::iter::once(target)
		.chain(doc.ancestors(target))
		.find(|&n| focus::focusable(doc, n));
	match focus_target {
		// Mouse focus shows a ring only on text fields until a key goes down.
		Some(node) => {
			focus::set_focus(doc, Some(node), focus::FocusType::Mouse);
		},
		None => focus::set_focus(doc, None, focus::FocusType::Mouse),
	}
	let drag = if field::is_field(doc, target) && doc.focused() == Some(target) {
		select::set_selection(doc, None);
		field::pointer_down(doc, target, p.pos, p.clicks, p.mods.shift)
	} else if select::can_start(doc, target) {
		select::pointer_down(doc, target, p.pos, p.clicks, p.mods.shift)
	} else {
		select::set_selection(doc, None);
		None
	};
	doc.input.drag = drag;
	focus_target.is_some() || drag.is_some()
}

/// Pointer moved over `hit`.
pub(super) fn moved<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: PointerInput,
) -> bool {
	ui_of(app).input.pointer = Some(p.pos);
	let mut ran = hover(app, ui_of, hit, &p);
	let doc: &mut Document = ui_of(app);
	let target = captured(doc).or(hit).unwrap_or_else(|| doc.root());
	let mut moved = event(EventKind::PointerMove, target, &p);
	ran |= dispatch(app, ui_of, &mut moved);
	let doc: &mut Document = ui_of(app);
	if !moved.is_prevented() {
		match doc.input.drag {
			Some(Drag::Field { node, unit, origin }) => field::drag(doc, node, unit, origin, p.pos),
			Some(Drag::Text { unit, origin }) => {
				if let Some(hit) = hit {
					select::drag(doc, hit, unit, origin, p.pos);
				}
			},
			None => {},
		}
	}
	update_cursor(doc, p.pos);
	ran
}

/// The nearest common inclusive ancestor of `a` and `b`.
fn common_ancestor(doc: &Document, a: NodeId, b: NodeId) -> Option<NodeId> {
	let chain: smallvec::SmallVec<[NodeId; 32]> =
		std::iter::once(a).chain(doc.ancestors(a)).collect();
	std::iter::once(b)
		.chain(doc.ancestors(b))
		.find(|n| chain.contains(n))
}

/// Button released over `hit`: `PointerUp` to the capture target, then Click
/// (and `DblClick` on a second click) at the common ancestor of the press and
/// release targets, unless the press started a drag out of the window.
pub(super) fn up<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	hit: Option<NodeId>,
	p: PointerInput,
) -> bool {
	let doc: &mut Document = ui_of(app);
	doc.input.pointer = Some(p.pos);
	let press = doc.input.press.filter(|press| press.button == p.button);
	let target = captured(doc).or(hit).unwrap_or_else(|| doc.root());
	if press.is_some() {
		doc.input.press = None;
		doc.input.drag = None;
	}
	let primary = p.button == PointerButton::Primary;
	if primary {
		set_chain(doc, ChainKind::Active, None);
	}
	let mut ran = dispatch(app, ui_of, &mut event(EventKind::PointerUp, target, &p));
	let doc: &mut Document = ui_of(app);
	if primary
		&& doc.input.drag_out.is_none()
		&& let Some(press) = press
		&& let Some(hit) = hit
		&& doc.contains(press.target)
		&& doc.contains(hit)
		&& let Some(click_target) = common_ancestor(doc, press.target, hit)
	{
		let clicked = PointerInput { clicks: press.clicks, ..p };
		ran |= dispatch(app, ui_of, &mut event(EventKind::Click, click_target, &clicked));
		if press.clicks == 2 {
			ran |= dispatch(app, ui_of, &mut event(EventKind::DblClick, click_target, &clicked));
		}
	}
	update_cursor(ui_of(app), p.pos);
	ran
}

/// Pointer left the window: the hovered chain empties.
pub(super) fn leave<A: 'static>(app: &mut A, ui_of: UiOf<A>) -> bool {
	let pos = ui_of(app).input.pointer.unwrap_or([0.0, 0.0]);
	let ran = hover(app, ui_of, None, &PointerInput::at(pos, Modifiers::default()));
	let doc: &mut Document = ui_of(app);
	doc.input.pointer = None;
	doc.input.cursor = Cursor::Default;
	doc.input.tooltip = None;
	ran
}

/// The cursor for `node`'s computed `cursor` at `pos` (`auto`: I-beam over
/// text fields and selectable text).
fn cursor_for(doc: &Document, node: NodeId, pos: [f32; 2]) -> Cursor {
	let n = doc.node(node);
	match n.style.computed.keyword(Property::Cursor) {
		Some(Keyword::Pointer) => Cursor::Pointer,
		Some(Keyword::Text) => Cursor::Text,
		Some(Keyword::Grab | Keyword::Move) => Cursor::Grab,
		Some(Keyword::Grabbing) => Cursor::Grabbing,
		Some(Keyword::Crosshair) => Cursor::Crosshair,
		Some(Keyword::ZoomIn) => Cursor::ZoomIn,
		Some(Keyword::NotAllowed) => Cursor::NotAllowed,
		Some(Keyword::Auto) | None => {
			if n.tag().is_some_and(Tag::is_text_field) || select::over_text(doc, node, pos) {
				Cursor::Text
			} else {
				Cursor::Default
			}
		},
		_ => Cursor::Default,
	}
}

/// The nearest non-empty `title` of `node` or an ancestor (an empty `title`
/// suppresses ancestors' tooltips, like the DOM).
fn title_of(doc: &Document, node: NodeId) -> Option<Cow<'_, str>> {
	let title = Atom::new("title");
	std::iter::once(node)
		.chain(doc.ancestors(node))
		.find_map(|n| doc.node(n).attr(title).and_then(AttrValue::text))
		.filter(|text| !text.is_empty())
}

/// Recomputes [`super::InputState::cursor`] and
/// [`super::InputState::tooltip`] for the pointer at `pos` (the explicit
/// capture target decides while it holds the pointer).
pub(super) fn update_cursor(doc: &mut Document, pos: [f32; 2]) {
	let node = match doc.input.press {
		Some(press) if press.explicit && doc.contains(press.capture) => Some(press.capture),
		_ => doc.input.hovered.filter(|&n| doc.contains(n)),
	};
	let cursor = node.map_or(Cursor::Default, |n| cursor_for(doc, n, pos));
	let title = node.and_then(|n| title_of(doc, n));
	let tooltip =
		(doc.input.tooltip.as_deref() != title.as_deref()).then(|| title.map(Cow::into_owned));
	doc.input.cursor = cursor;
	if let Some(tooltip) = tooltip {
		doc.input.tooltip = tooltip;
	}
}

impl Document {
	/// Routes pointer moves and the release to `node` until the button is
	/// released, and takes the cursor from it (DOM `setPointerCapture`).
	/// Without it, the press target captures implicitly. No-op when no button
	/// is down.
	pub const fn set_pointer_capture(&mut self, node: NodeId) {
		if let Some(press) = &mut self.input.press {
			press.capture = node;
			press.explicit = true;
		}
	}

	/// Returns capture to the press target (DOM `releasePointerCapture`).
	pub const fn release_pointer_capture(&mut self) {
		if let Some(press) = &mut self.input.press {
			press.capture = press.target;
			press.explicit = false;
		}
	}
}
