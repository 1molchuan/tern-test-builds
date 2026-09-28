//! Input: platform-agnostic input events in, DOM-style dispatch out.
//!
//! Hit testing ([`crate::paint::hit_test`]) finds the target; handlers run
//! target → ancestors (bubbling) until one calls [`Event::stop`]. Default
//! actions run unless [`Event::prevent`] is called: wheel scrolls the nearest
//! scroll container (chaining, `overscroll-behavior`, then settling onto a
//! scroll-snap position), clicks focus focusable elements, keys edit a
//! focused `<input>` or `<textarea>`. The module also maintains the
//! `:hover` / `:active` / `:focus*` state flags, pointer capture, the cursor
//! (CSS `cursor`, I-beam over selectable text) and the tooltip (`title`
//! attribute).
//!
//! Handlers receive the whole app (`&mut A`); the UI is reached through the
//! `ui_of` accessor between handler calls, so handlers may mutate the tree
//! freely (removed nodes are skipped). Events raised by default actions and
//! document-level calls (Focus, Blur, Input, Scroll) are queued and delivered
//! at the end of [`Ui::handle_input`] (or by [`Ui::dispatch_pending`]).

mod dispatch;
mod field;
mod focus;
mod keys;
mod pointer;
mod scroll;
mod select;
mod smooth;
mod snap;
#[cfg(test)]
mod tests;
mod textops;

use std::collections::VecDeque;

pub use scroll::{ScrollBehavior, ScrollBlock};
use smallvec::SmallVec;

use crate::{Document, ElementState, NodeId, Ui};

/// How input code reaches the UI inside the app between handler calls.
type UiOf<A> = fn(&mut A) -> &mut Ui<A>;

/// A document text position: text node and byte offset.
type TextPos = (NodeId, usize);

/// Events handlers can subscribe to (`on:<name>` in markup).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventKind {
	/// Primary button click (down + up on the same element).
	Click,
	/// Second click of a double click.
	DblClick,
	/// Button pressed.
	PointerDown,
	/// Button released.
	PointerUp,
	/// Pointer moved.
	PointerMove,
	/// Pointer entered the element (does not bubble).
	PointerEnter,
	/// Pointer left the element (does not bubble).
	PointerLeave,
	/// Wheel / trackpad scroll.
	Wheel,
	/// A scroll container's offset changed (does not bubble).
	Scroll,
	/// Key pressed.
	KeyDown,
	/// Key released.
	KeyUp,
	/// A text field's value changed.
	Input,
	/// Element gained focus (does not bubble).
	Focus,
	/// Element lost focus (does not bubble).
	Blur,
}

/// Pointer buttons.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerButton {
	/// Left / primary.
	#[default]
	Primary,
	/// Right / secondary.
	Secondary,
	/// Middle / auxiliary.
	Auxiliary,
}

/// Modifier keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
	/// Shift.
	pub shift: bool,
	/// Control.
	pub ctrl:  bool,
	/// Option / Alt.
	pub alt:   bool,
	/// Command / Meta.
	pub meta:  bool,
}

/// Keys the UI distinguishes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
	/// A printable character (lowercase for letters; `mods.shift` tells case).
	Char(char),
	/// Return.
	Enter,
	/// Escape.
	Escape,
	/// Tab.
	Tab,
	/// Backspace.
	Backspace,
	/// Forward delete.
	Delete,
	/// Arrow left.
	Left,
	/// Arrow right.
	Right,
	/// Arrow up.
	Up,
	/// Arrow down.
	Down,
	/// Home.
	Home,
	/// End.
	End,
	/// Page up.
	PageUp,
	/// Page down.
	PageDown,
	/// Space bar.
	Space,
	/// Anything else (platform key code).
	Other(u16),
}

/// Mouse cursors the UI can request (CSS `cursor` values used by the page).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
	/// `default`.
	#[default]
	Default,
	/// `pointer`.
	Pointer,
	/// `text` (and `auto` over selectable text).
	Text,
	/// `grab`.
	Grab,
	/// `grabbing`.
	Grabbing,
	/// `crosshair`.
	Crosshair,
	/// `zoom-in`.
	ZoomIn,
	/// `not-allowed`.
	NotAllowed,
}

/// Scroll gesture phase (trackpads report phases; wheels do not).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScrollPhase {
	/// No phase information (mouse wheel).
	#[default]
	None,
	/// Fingers touched down.
	Began,
	/// Ongoing.
	Changed,
	/// Fingers lifted.
	Ended,
	/// Gesture cancelled.
	Cancelled,
}

/// Editing commands delivered by the platform's key bindings (macOS
/// `doCommandBySelector:`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(missing_docs, reason = "names are the standard text-editing commands")]
pub enum EditCommand {
	MoveLeft { extend: bool },
	MoveRight { extend: bool },
	MoveWordLeft { extend: bool },
	MoveWordRight { extend: bool },
	MoveLineStart { extend: bool },
	MoveLineEnd { extend: bool },
	MoveUp { extend: bool },
	MoveDown { extend: bool },
	MoveDocStart { extend: bool },
	MoveDocEnd { extend: bool },
	DeleteBackward,
	DeleteForward,
	DeleteWordBackward,
	DeleteWordForward,
	DeleteToLineStart,
	InsertNewline,
	InsertTab,
	Cancel,
	SelectAll,
	Copy,
	Cut,
	Paste,
	Undo,
	Redo,
}

/// Raw input fed to [`Ui::handle_input`] (translated from platform events by
/// the host). Positions are viewport CSS px.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs, reason = "variant docs describe their fields; x/y/mods are uniform")]
pub enum InputEvent {
	/// Pointer moved (viewport CSS px); `buttons` down while moving.
	PointerMove { x: f32, y: f32, mods: Modifiers },
	/// Button pressed; `clicks` is the platform click count.
	PointerDown { x: f32, y: f32, button: PointerButton, clicks: u32, mods: Modifiers },
	/// Button released.
	PointerUp { x: f32, y: f32, button: PointerButton, mods: Modifiers },
	/// Pointer left the window.
	PointerLeave,
	/// Scroll deltas in CSS px, web convention (positive `dy` scrolls content up
	/// / toward the end).
	Wheel {
		x:        f32,
		y:        f32,
		dx:       f32,
		dy:       f32,
		precise:  bool,
		phase:    ScrollPhase,
		momentum: ScrollPhase,
		mods:     Modifiers,
	},
	/// Key pressed (`repeat` for auto-repeat).
	KeyDown { key: Key, mods: Modifiers, repeat: bool },
	/// Key released.
	KeyUp { key: Key, mods: Modifiers },
	/// Committed text for the focused field.
	Text(String),
	/// IME marked text for the focused field (`cursor` = selected range in
	/// chars).
	Preedit { text: String, cursor: Option<(usize, usize)> },
	/// Editing command for the focused field.
	Command(EditCommand),
	/// Clipboard text to insert (the host answers `EditCommand::Paste` with
	/// this).
	Paste(String),
	/// The window gained or lost key focus.
	WindowFocus(bool),
}

/// A dispatched event, passed to handlers.
#[derive(Clone, Debug)]
pub struct Event {
	/// What happened.
	pub kind:    EventKind,
	/// The innermost node the event is about.
	pub target:  NodeId,
	/// The node whose handler is running (changes while bubbling).
	pub current: NodeId,
	/// Pointer position in viewport CSS px (pointer and wheel events).
	pub x:       f32,
	/// Pointer position in viewport CSS px.
	pub y:       f32,
	/// Button for pointer down/up/click.
	pub button:  PointerButton,
	/// Click count (1, 2, …) for pointer down / click / dblclick.
	pub clicks:  u32,
	/// Wheel deltas in CSS px (web convention).
	pub delta:   [f32; 2],
	/// Whether wheel deltas are pixel-precise (trackpad).
	pub precise: bool,
	/// Modifier keys.
	pub mods:    Modifiers,
	/// Key for key events.
	pub key:     Option<Key>,
	stopped:     bool,
	prevented:   bool,
}

impl Event {
	/// A new event of `kind` at `target` with zeroed details.
	pub const fn new(kind: EventKind, target: NodeId) -> Self {
		Self {
			kind,
			target,
			current: target,
			x: 0.0,
			y: 0.0,
			button: PointerButton::Primary,
			clicks: 0,
			delta: [0.0, 0.0],
			precise: false,
			mods: Modifiers { shift: false, ctrl: false, alt: false, meta: false },
			key: None,
			stopped: false,
			prevented: false,
		}
	}

	/// Stops bubbling to ancestors (DOM `stopPropagation`).
	pub const fn stop(&mut self) {
		self.stopped = true;
	}

	/// Suppresses the default action (DOM `preventDefault`).
	pub const fn prevent(&mut self) {
		self.prevented = true;
	}

	/// Whether [`Event::stop`] was called.
	pub const fn is_stopped(&self) -> bool {
		self.stopped
	}

	/// Whether [`Event::prevent`] was called.
	pub const fn is_prevented(&self) -> bool {
		self.prevented
	}
}

/// Per-node input bookkeeping. Text-field fields apply to `<input>` and
/// `<textarea>` elements; layout shapes `value` (with `preedit` spliced in at
/// `caret`), paint draws caret and selection from them.
#[derive(Clone, Debug, Default)]
pub struct NodeInput {
	/// Current field value.
	pub value:       String,
	/// Caret byte offset into `value`.
	pub caret:       usize,
	/// Selection anchor byte offset (`== caret` when collapsed).
	pub anchor:      usize,
	/// IME composition in progress, shown at `caret`.
	pub preedit:     Option<Preedit>,
	/// Horizontal scroll of an `<input>`'s text in CSS px (keeps the caret
	/// visible; a `<textarea>` scrolls as a scroll container instead).
	pub scroll_x:    f32,
	/// Document time (ms) of the last caret move; blink phase starts there.
	pub caret_epoch: f64,
	/// Document time (ms) of the last scroll of this container (overlay
	/// scrollbar fade).
	pub last_scroll: f64,
	/// Undo history (text fields that were edited).
	history:         Option<Box<field::History>>,
	/// Paragraph x a textarea's caret keeps across consecutive Up/Down moves.
	goal_x:          Option<f32>,
}

/// IME marked text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preedit {
	/// Marked text.
	pub text:   String,
	/// Selected range inside the marked text, in bytes.
	pub cursor: Option<(usize, usize)>,
}

/// A document text selection between two text positions (text node, byte
/// offset), in the order the user made it (`anchor` may follow `focus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
	/// Where the selection started.
	pub anchor: (NodeId, usize),
	/// Where it currently ends.
	pub focus:  (NodeId, usize),
}

/// Document-wide input state (hovered chain, pressed node, focus, capture,
/// cursor, tooltip).
#[derive(Default)]
pub struct InputState {
	/// Cursor the host should show.
	pub cursor:         Cursor,
	/// Tooltip text the host should show (`title` of the hovered element).
	pub tooltip:        Option<String>,
	/// Caret rect `[x, y, w, h]` in viewport CSS px of the focused text field
	/// (for IME).
	pub caret:          Option<[f32; 4]>,
	/// The focused element.
	pub focused:        Option<NodeId>,
	/// Current document text selection.
	pub selection:      Option<Selection>,
	/// Text for the host to put on the clipboard (set by copy/cut; the host
	/// takes it).
	pub copied:         Option<String>,
	/// Deepest hovered element.
	hovered:            Option<NodeId>,
	/// Elements with `:hover`, deepest first.
	hover_chain:        Vec<NodeId>,
	/// Elements with `:active`, deepest first.
	active_chain:       Vec<NodeId>,
	/// Elements with `:focus-within`, deepest first.
	focus_chain:        Vec<NodeId>,
	/// The pressed button, while down.
	press:              Option<Press>,
	/// The selection drag in progress, while the primary button is down.
	drag:               Option<Drag>,
	/// Last pointer position in the window.
	pointer:            Option<[f32; 2]>,
	/// The last user focus change was a click (Blink `LastFocusType() ==
	/// kMouse`).
	last_focus_mouse:   bool,
	/// A key without Control/Option/Command went down since the last click
	/// focus change (Blink `HadKeyboardEvent`).
	had_keyboard_event: bool,
	/// The window is not key (no caret blinking).
	window_blurred:     bool,
	/// A text field's caret moved or its value changed: bring it into view
	/// after layout.
	reveal:             bool,
	/// Caret blink phase last painted.
	blink_on:           bool,
	/// Events raised by default actions and document calls, awaiting delivery.
	pending:            VecDeque<Event>,
	/// Recently scrolled boxes whose overlay scrollbars are fading.
	scrolling:          SmallVec<[NodeId; 4]>,
	/// The box a trackpad scroll gesture latched onto.
	latch:              Option<NodeId>,
	/// Running smooth scrolls.
	smooth:             SmallVec<[smooth::Animation; 2]>,
	/// User scrolls of scroll-snap containers awaiting their end.
	snaps:              SmallVec<[snap::Pending; 2]>,
	/// The selection's endpoints in tree order.
	ordered:            Option<(TextPos, TextPos)>,
	/// The text caret is not painted (screenshots).
	caret_hidden:       bool,
}

impl InputState {
	/// Whether the text caret is hidden (see [`Document::set_caret_hidden`]).
	pub const fn caret_hidden(&self) -> bool {
		self.caret_hidden
	}
}

impl Document {
	/// Hides or shows the focused text field's caret (screenshots hide it,
	/// like Playwright's `caret: "hide"`). Editing is unaffected.
	pub fn set_caret_hidden(&mut self, hidden: bool) {
		if self.input.caret_hidden != hidden {
			self.input.caret_hidden = hidden;
			if let Some(node) = self.focused() {
				self.mark_paint(node);
			}
		}
	}
}

/// Selection granularity of a pointer drag (single, double, triple click).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unit {
	/// Characters.
	Char,
	/// Words.
	Word,
	/// Whole paragraphs (inline formatting contexts / the whole field).
	Paragraph,
}

/// A pointer drag extending a selection.
#[derive(Clone, Copy, Debug)]
enum Drag {
	/// Selecting inside text field `node`; `origin` is the initially selected
	/// byte range (anchor twice for character drags).
	Field {
		/// The field.
		node:   NodeId,
		/// Granularity.
		unit:   Unit,
		/// Initial range.
		origin: (usize, usize),
	},
	/// Selecting document text; `origin` is the initially selected range.
	Text {
		/// Granularity.
		unit:   Unit,
		/// Initial range.
		origin: (TextPos, TextPos),
	},
}

/// A pressed pointer button.
#[derive(Clone, Copy, Debug)]
struct Press {
	/// Element the press hit.
	target:   NodeId,
	/// Element receiving moves and the release.
	capture:  NodeId,
	/// Capture was set with [`Document::set_pointer_capture`].
	explicit: bool,
	/// Which button.
	button:   PointerButton,
	/// Platform click count of the press.
	clicks:   u32,
}

/// The state-flag chains input maintains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChainKind {
	/// `:hover`.
	Hover,
	/// `:active`.
	Active,
	/// `:focus-within`.
	FocusWithin,
}

/// Up to one chain of nodes (target plus ancestors).
type Chain = SmallVec<[NodeId; 32]>;

/// Sets or clears `flag` on `node`, restyling it when it changed.
fn set_flag(doc: &mut Document, node: NodeId, flag: ElementState, on: bool) {
	let state = &mut doc.node_mut(node).state;
	if state.contains(flag) != on {
		state.set(flag, on);
		doc.mark_style(node);
	}
}

/// Makes `node` and its ancestors the chain of `kind`, flipping the flag on
/// nodes that left or joined. Returns `(left deepest first, joined outermost
/// first)`, or `None` when the chain is unchanged.
fn set_chain(doc: &mut Document, kind: ChainKind, node: Option<NodeId>) -> Option<(Chain, Chain)> {
	let flag = match kind {
		ChainKind::Hover => ElementState::HOVER,
		ChainKind::Active => ElementState::ACTIVE,
		ChainKind::FocusWithin => ElementState::FOCUS_WITHIN,
	};
	let mut chain = Chain::new();
	if let Some(node) = node.filter(|&n| doc.contains(n)) {
		chain.push(node);
		chain.extend(doc.ancestors(node));
	}
	let list = match kind {
		ChainKind::Hover => &mut doc.input.hover_chain,
		ChainKind::Active => &mut doc.input.active_chain,
		ChainKind::FocusWithin => &mut doc.input.focus_chain,
	};
	if list[..] == chain[..] {
		return None;
	}
	let mut old = std::mem::take(list);
	let mut left = Chain::new();
	for &n in &old {
		if !chain.contains(&n) && doc.contains(n) {
			set_flag(doc, n, flag, false);
			left.push(n);
		}
	}
	let mut joined = Chain::new();
	for &n in chain.iter().rev() {
		if !old.contains(&n) {
			set_flag(doc, n, flag, true);
			joined.push(n);
		}
	}
	old.clear();
	old.extend_from_slice(&chain);
	match kind {
		ChainKind::Hover => doc.input.hover_chain = old,
		ChainKind::Active => doc.input.active_chain = old,
		ChainKind::FocusWithin => doc.input.focus_chain = old,
	}
	Some((left, joined))
}

/// The byte range of text node `text` covered by the document selection, if
/// any (paint draws `::selection` highlights from it).
pub fn selection_range(doc: &crate::Document, text: NodeId) -> Option<(usize, usize)> {
	select::range_in(doc, text)
}

/// The document selection as text (DOM `getSelection().toString()`): text
/// nodes in tree order, a line break between paragraphs; empty when nothing
/// is selected.
pub fn selection_text(doc: &crate::Document) -> String {
	select::text(doc)
}

/// Blink half-period of the text caret, ms.
const CARET_BLINK_MS: f64 = 500.0;

/// Advances time-based input state (scroll-snap settles, smooth scrolls,
/// caret blink, overlay scrollbar fade). Returns whether another frame is
/// needed for it.
pub(crate) fn tick(doc: &mut crate::Document) -> bool {
	if let Some(focused) = doc.input.focused
		&& (!doc.contains(focused) || !doc.is_attached(focused))
	{
		focus::set_focus(doc, None, focus::FocusType::Script);
	}
	let settling = snap::tick(doc);
	let smoothing = smooth::tick(doc);
	let fading = scroll::tick(doc);
	let blinking = if let Some(node) = focus::focused_field(doc) {
		// A caret move or value change outside `handle_input` (script value,
		// focus) is brought into view here.
		let follow = std::mem::take(&mut doc.input.reveal);
		if follow {
			doc.flush();
		}
		field::reveal(doc, node, follow);
		if doc.input.window_blurred {
			false
		} else {
			let elapsed = (doc.now - doc.node(node).input.caret_epoch).max(0.0);
			let on = ((elapsed / CARET_BLINK_MS) as u64).is_multiple_of(2);
			if on != doc.input.blink_on {
				doc.input.blink_on = on;
				doc.mark_paint(node);
			}
			true
		}
	} else {
		doc.input.caret = None;
		false
	};
	settling || smoothing || fading || blinking
}

/// Hit testing used by [`handle`]: viewport point → topmost node.
type HitTest<'a> = &'a dyn Fn(&Document, f32, f32) -> Option<NodeId>;

/// [`Ui::update_hover`] with an injectable hit test.
fn update_hover<A: 'static>(app: &mut A, ui_of: UiOf<A>, hit_test: HitTest<'_>) -> bool {
	let doc: &mut Document = ui_of(app);
	let Some(pos) = doc.input.pointer else {
		return false;
	};
	if doc.input.press.is_some() || !doc.paint.dirty {
		return false;
	}
	let hit = hit_test(doc, pos[0], pos[1]).and_then(|node| dispatch::element_of(doc, node));
	let before = doc.input.hovered;
	pointer::hover(app, ui_of, hit, &pointer::PointerInput::at(pos, Modifiers::default()));
	dispatch::flush_pending(app, ui_of);
	let doc: &mut Document = ui_of(app);
	pointer::update_cursor(doc, pos);
	if before == hit {
		return false;
	}
	doc.flush();
	true
}

/// [`Ui::handle_input`] with an injectable hit test.
fn handle<A: 'static>(
	app: &mut A,
	ui_of: UiOf<A>,
	event: InputEvent,
	hit_test: HitTest<'_>,
) -> bool {
	let hit = |app: &mut A, x: f32, y: f32| {
		let doc: &Document = ui_of(app);
		hit_test(doc, x, y).and_then(|node| dispatch::element_of(doc, node))
	};
	let handled = match event {
		InputEvent::PointerMove { x, y, mods } => {
			let target = hit(app, x, y);
			pointer::moved(app, ui_of, target, pointer::PointerInput::at([x, y], mods))
		},
		InputEvent::PointerDown { x, y, button, clicks, mods } => {
			let target = hit(app, x, y);
			pointer::down(app, ui_of, target, pointer::PointerInput {
				pos: [x, y],
				button,
				clicks,
				mods,
			})
		},
		InputEvent::PointerUp { x, y, button, mods } => {
			let target = hit(app, x, y);
			pointer::up(app, ui_of, target, pointer::PointerInput {
				pos: [x, y],
				button,
				clicks: 0,
				mods,
			})
		},
		InputEvent::PointerLeave => pointer::leave(app, ui_of),
		InputEvent::Wheel { x, y, dx, dy, precise, phase, momentum, mods } => {
			let target = hit(app, x, y);
			scroll::wheel(app, ui_of, target, scroll::Wheel {
				pos: [x, y],
				delta: [dx, dy],
				precise,
				phase,
				momentum,
				mods,
			})
		},
		InputEvent::KeyDown { key, mods, .. } => keys::down(app, ui_of, key, mods),
		InputEvent::KeyUp { key, mods } => keys::up(app, ui_of, key, mods),
		InputEvent::Text(text) => keys::text(ui_of(app), &text, field::Group::Typing),
		InputEvent::Paste(text) => keys::text(ui_of(app), &text, field::Group::None),
		InputEvent::Preedit { text, cursor } => keys::preedit(ui_of(app), Preedit { text, cursor }),
		InputEvent::Command(command) => keys::command(ui_of(app), command),
		InputEvent::WindowFocus(focused) => {
			let doc: &mut Document = ui_of(app);
			doc.input.window_blurred = !focused;
			focus::update_visible(doc);
			if let Some(node) = doc.focused() {
				doc.mark_paint(node);
			}
			false
		},
	};
	dispatch::flush_pending(app, ui_of);
	let doc: &mut Document = ui_of(app);
	if std::mem::take(&mut doc.input.reveal) {
		doc.flush();
		if let Some(node) = focus::focused_field(doc) {
			field::reveal(doc, node, true);
		}
	}
	handled
}

impl<A: 'static> Ui<A> {
	/// Feeds one input event: updates hover/active/focus state, dispatches to
	/// handlers (which get `&mut A` via `ui_of`), runs default actions and
	/// delivers the events they raised.
	///
	/// Returns whether anything handled it: a handler ran or a default action
	/// consumed it. Keys are the exception while a text field is focused: only
	/// [`Event::prevent`] or a default action consumes a `KeyDown`, so unhandled
	/// keys reach the host's text input system (which answers with
	/// [`InputEvent::Text`] / [`InputEvent::Command`]). Text, preedit, paste
	/// and editing commands are consumed when a field is focused.
	pub fn handle_input(app: &mut A, ui_of: fn(&mut A) -> &mut Self, event: InputEvent) -> bool {
		handle(app, ui_of, event, &crate::paint::hit_test)
	}

	/// Re-hit-tests the last pointer position after content moved under a
	/// stationary pointer (Blink's hover update after the frame lifecycle):
	/// flips `:hover` and fires `PointerLeave` / `PointerEnter` for the change,
	/// without a `PointerMove`. Call once per frame after [`Document::update`]
	/// (layout current). Skipped while the pointer is outside the window or a
	/// button is down (capture), and when nothing was repainted since the last
	/// scene. Returns whether the hovered element changed (style is flushed
	/// again then; the caller should request another frame).
	pub fn update_hover(app: &mut A, ui_of: fn(&mut A) -> &mut Self) -> bool {
		update_hover(app, ui_of, &crate::paint::hit_test)
	}

	/// Delivers events queued outside [`Ui::handle_input`] (Focus/Blur from
	/// [`Document::focus`] / [`Document::blur`] called by app code). Returns
	/// whether any handler ran.
	pub fn dispatch_pending(app: &mut A, ui_of: fn(&mut A) -> &mut Self) -> bool {
		dispatch::flush_pending(app, ui_of)
	}
}
