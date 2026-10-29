//! Input: platform-agnostic input events in, DOM-style dispatch out.
//!
//! Hit testing ([`crate::paint::hits`]) finds the target (the wheel's also
//! stops at `pointer-events: -stencil-wheel` content, which passes the rest
//! of the pointer's input through); handlers run
//! target → ancestors (bubbling) until one calls [`Event::stop`]. Default
//! actions run unless [`Event::prevent`] is called: wheel scrolls the nearest
//! scroll container (chaining, `overscroll-behavior`, then settling onto a
//! scroll-snap position). Discrete wheel travel glides
//! ([`crate::WheelScroll`]) unless [`Document::smooth_scroll`] is off;
//! precise gestures stay direct, and reduced motion or turning the
//! preference off resolves pending travel.
//! Clicks focus focusable elements, keys edit a
//! focused `<input>` or `<textarea>`, or reach the focused element with an
//! [`EditContext`] as [`EventKind::BeforeInput`] ([`edit`]: app-owned text
//! such as a code editor's). The module also maintains the
//! `:hover` / `:active` / `:focus*` state flags, pointer capture, the cursor
//! (CSS `cursor`, I-beam over selectable text) and the tooltip to show
//! (`title`, or an icon-only control's `aria-label`, after the pointer rests;
//! see [`Tooltip`]). Popups registered with [`Ui::light_dismiss`] close when
//! a press, scroll or pinch starts outside them, before any handler sees it.
//! System drag and drop follows HTML5's (`dragenter`,
//! `dragover`, `dragleave`, `drop`, `dragend`): drops onto the window reach
//! the element under the pointer that accepts them in `DragOver`
//! ([`Event::set_drop_operation`], [`InputState::drop_operation`]), and
//! [`Document::start_drag`] drags the app's data out (or within the window,
//! where the host drags nothing out: [`Ui::drag_inside`]). Text fields are
//! spell-checked through a driver-provided [`spelling::SpellChecker`]
//! following the HTML `spellcheck` attribute ([`spelling`]). A host whose
//! text system edits fields itself (Apple Pencil writing on iPadOS) finds
//! the fields under the pencil ([`Document::handwriting_fields`]), focuses
//! the one written in ([`InputEvent::FocusField`]), measures its characters
//! ([`Document::field_lines`]) and selects the range it then types over
//! ([`InputEvent::Select`]).
//!
//! Pointer events carry the [`Pointer`] behind them (mouse, pen or touch;
//! [`Event::pointer`]); a host that takes a pen or touch contact away sends
//! [`InputEvent::PointerCancel`], delivered as [`EventKind::PointerCancel`]
//! with no release or click; a press whose release never came (a second
//! press of the same pointer and button) is canceled the same way before
//! the new press. Gestures: trackpad and two-finger pinches
//! arrive as [`EventKind::Magnify`], rotations as [`EventKind::Rotate`]
//! (a phased gesture stays with the element its `Began` hit), two-finger
//! double taps as [`EventKind::SmartMagnify`] — none has a default action.
//! A horizontal trackpad scroll that no scroll container takes is offered as
//! a navigation [`EventKind::Swipe`], which a handler claims by preventing
//! its `Began` (Safari's back/forward swipe; see [`SWIPE_DISTANCE`] and
//! [`SWIPE_COMMIT`]); three fingers moving together on the trackpad
//! ([`InputEvent::FingerSwipe`]) are offered the same way in any direction,
//! and discrete three-finger swipes arrive as a lone `Ended`
//! ([`Event::swipe_kind`] tells the two apart). Force
//! Touch pressure reaching stage 2 during a press fires
//! [`EventKind::ForceClick`]. Touch contacts get the defaults of a touch
//! screen: no hover or tooltip, a tap clicks, a drag past [`TOUCH_SLOP`]
//! pans the nearest scroll container (canceling the press) with
//! rubber-band overscroll, momentum and spring back after the finger lifts
//! ([`FLING_DECAY`], [`RUBBER_BAND`], [`SPRING_RATE`]), a press held
//! [`LONG_PRESS_MS`] opens the context menu (a secondary press, no click)
//! or, on selectable text, selects the word and offers Copy when it lifts,
//! and two fingers pinch and rotate; CSS `touch-action` takes pans and
//! pinches away (`none`: every finger reaches the document as its own
//! pointer, as drawing surfaces need; [`InputState::raw_touches`]). Pen
//! pointers say when their eraser end is used ([`Pointer::eraser`]); a move
//! may carry the host's predicted samples ([`Event::predicted`]); Apple
//! Pencil double taps and squeezes arrive at the focused element as
//! [`EventKind::Pencil`]. Momentum and springs keep
//! [`Document::update`] asking for frames; the long-press timer is part of
//! [`Ui::next_timer_due`] and fires from [`crate::run_callbacks`]. Where the
//! platform ends trackpad scrolls without momentum
//! ([`Document::kinetic_wheel`]), the engine coasts them on itself as
//! momentum-phase Wheel events, sent from [`crate::run_callbacks`].
//! Overlay scrollbars flash when the pointer enters their container, stay
//! shown while it is over one, and drag by their thumb ([`scrollbar`]); a
//! text selection dragged past a scroll container's edge scrolls it
//! ([`autoscroll`]).
//!
//! Handlers receive the whole app (`&mut A`); the UI is reached through the
//! `ui_of` accessor between handler calls, so handlers may mutate the tree
//! freely (removed nodes are skipped). Events raised by default actions and
//! document-level calls (Focus, Blur, Input, Scroll) are queued and delivered
//! at the end of [`Ui::handle_input`] (or by [`Ui::dispatch_pending`]).

mod assist;
mod autoscroll;
mod caret;
pub(crate) mod dismiss;
pub(crate) mod dispatch;
mod drag;
pub mod edit;
mod field;
mod focus;
mod gesture;
pub(crate) mod glyphs;
mod host_text;
mod keys;
mod kinetic;
mod momentum;
mod pointer;
mod scroll;
mod scrollbar;
mod select;
mod shortcut;
mod smooth;
mod snap;
pub mod spelling;
mod swipe;
#[cfg(test)]
mod tests;
mod tooltip;
mod touch;
mod wheel_smooth;

use std::{collections::VecDeque, ops::Range, rc::Rc};

pub(crate) use assist::perform as perform_action;
pub use caret::CaretAnimation;
pub(crate) use caret::{caret_due, caret_fading, caret_opacity};
pub use drag::{Blob, DragData, DragImage, DragKinds, DragOps, DragOut, DropOp};
pub use edit::{AccessibleText, BeforeInput, EditContext, MAX_ACCESSIBLE_TEXT};
pub use host_text::FieldLine;
pub use momentum::{FLING_DECAY, FLING_MIN, FLING_STOP, RUBBER_BAND, SPRING_RATE};
pub use scroll::{ScrollBehavior, ScrollBlock};
pub(crate) use scroll::{align_axis, programmatic_scroller};
pub(crate) use select::Bounds;
pub use shortcut::{KeyPress, Shortcut, ShortcutError};
use smallvec::SmallVec;
pub use swipe::{SWIPE_COMMIT, SWIPE_DECIDE, SWIPE_DISTANCE, SWIPE_FLICK, SWIPE_FLICK_PROGRESS};
pub use tooltip::{TOOLTIP_DELAY_MS, TOOLTIP_WARM_MS, Tooltip};
pub use touch::{LONG_PRESS_MS, TOUCH_SLOP};

use crate::{Document, ElementState, NodeId, Ui, css::Keyword, gfx, paint::Hits};

/// How input code reaches the UI inside the app between handler calls.
type UiOf<A> = fn(&mut A) -> &mut Ui<A>;

/// A position in the document's text: a text node and a byte offset into it.
///
/// DOM `Range` boundary points inside text nodes: returned by
/// [`Document::text_position_at`], measured by [`Document::caret_rect`] and
/// [`Document::text_rects`], and the ends of a [`Selection`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TextPos {
	/// The text node.
	pub node:   NodeId,
	/// Byte offset into the node's text.
	pub offset: usize,
}

impl TextPos {
	/// Offset `offset` of text node `node`.
	pub const fn new(node: NodeId, offset: usize) -> Self {
		Self { node, offset }
	}
}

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
	/// The pointer's press ended without a release (DOM `pointercancel`):
	/// the host took a pen or touch contact away, the document started
	/// panning a scroll container with a touch drag, or the pointer pressed
	/// the same button again with no release in between. Fired at the
	/// capture target; no `PointerUp` or `Click` follows.
	PointerCancel,
	/// The element holding the pointer (the press target, or the
	/// [`Document::set_pointer_capture`] node) left the document while the
	/// button was down: fired at the root, once, before the next move or the
	/// release, which then go to the element under the pointer (DOM
	/// `lostpointercapture` at the document). A release that finds its
	/// capture target in place fires none.
	LostPointerCapture,
	/// Wheel / trackpad scroll.
	Wheel,
	/// Pinch zoom (trackpad pinch, two-finger touch pinch, Ctrl+wheel on
	/// hosts that report pinches so): [`Event::scale`] is this step's zoom
	/// factor about the anchor ([`Event::x`], [`Event::y`]),
	/// [`Event::phase`] the gesture phase. A phased gesture stays with the
	/// element its `Began` hit. No default action.
	Magnify,
	/// Two-finger rotation (trackpad or touch): [`Event::rotation`] is this
	/// step's increment in degrees, positive clockwise, [`Event::phase`] the
	/// gesture phase. No default action.
	Rotate,
	/// Trackpad two-finger double tap at [`Event::x`], [`Event::y`] (Safari's
	/// smart zoom): toggle between an overview and a close-up there. No
	/// default action.
	SmartMagnify,
	/// Navigation swipe ([`Event::swipe`] is the way the fingers moved,
	/// [`Event::phase`] and [`Event::progress`] its course). A horizontal
	/// trackpad scroll gesture that no scroll container could take (and no
	/// `Wheel` handler prevented) offers a `Began`; a handler that prevents it
	/// claims the gesture, which then reports `Changed` with the progress
	/// `0..=1` toward navigating and ends `Ended` (navigate) or `Canceled`
	/// (spring back) when the fingers lift; once a handler removed the
	/// element the gesture was offered at, its rest goes to the element
	/// whose handler claimed it. Unclaimed, the gesture stays a
	/// scroll. Three fingers moving together on the trackpad
	/// ([`InputEvent::FingerSwipe`]) are offered the same way, vertically
	/// too, whether or not anything scrolls under them (they never scroll).
	/// Discrete swipes (three-finger `swipeWithEvent:`) arrive as a lone
	/// `Ended` with progress 1. [`Event::swipe_kind`] says which fingers;
	/// [`Document::finger_swipes`] off, only two-finger ones arrive.
	Swipe,
	/// Force click (Force Touch trackpad pressure reached stage 2 while the
	/// primary button is down; DOM `webkitmouseforcedown`). Preventing it
	/// suppresses the `Click` of the release.
	ForceClick,
	/// A scroll container's offset changed (does not bubble).
	Scroll,
	/// Key pressed.
	KeyDown,
	/// Key released.
	KeyUp,
	/// A text field's value changed.
	Input,
	/// Text input for the focused element with an [`EditContext`]:
	/// committed text, IME composition, an editing command, pasted text or
	/// an assistive selection ([`Event::before_input`]). The handler applies
	/// it and calls [`Event::prevent`]; bubbles.
	BeforeInput,
	/// Element gained focus (does not bubble).
	Focus,
	/// Element lost focus (does not bubble).
	Blur,
	/// Focus moved into the element or a descendant (DOM `focusin`): fired
	/// at the newly focused element right after its `Focus`, and bubbles.
	FocusIn,
	/// Focus left the element or a descendant (DOM `focusout`): fired at
	/// the element losing focus right after its `Blur`, and bubbles. Check
	/// [`Document::focused`] to tell a move within a subtree from leaving it.
	FocusOut,
	/// A system drag entered the element (HTML `dragenter`: fired at the
	/// element under the pointer when it changes, before the previous one's
	/// `DragLeave`).
	DragEnter,
	/// A system drag is over the element (HTML `dragover`, after every enter
	/// or move): answer with [`Event::set_drop_operation`].
	DragOver,
	/// A system drag left the element, left the window or dropped (HTML
	/// `dragleave`).
	DragLeave,
	/// A system drag was dropped on the element, which accepted it; the data
	/// is in [`Event::data`].
	Drop,
	/// A drag out of the window started with [`Document::start_drag`] ended,
	/// at its source element ([`Event::drop_operation`] is what the target
	/// did).
	DragEnd,
	/// The element's web view ([`Document::embed_web`]) reported something
	/// ([`Event::web`]; delivered by [`Ui::web_event`]).
	WebView,
	/// An Apple Pencil gesture ([`Event::pencil`]: a double tap on its side
	/// or a squeeze, with the action the user prefers; a squeeze's course
	/// in [`Event::phase`]), fired at the focused element (the root without
	/// one) and bubbling. No default action.
	Pencil,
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
	/// Back side button (DOM button 3).
	Back,
	/// Forward side button (DOM button 4).
	Forward,
}

/// Modifier keys.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
	/// Shift.
	pub shift:     bool,
	/// Control.
	pub ctrl:      bool,
	/// Option / Alt.
	pub alt:       bool,
	/// Command / Meta.
	pub meta:      bool,
	/// The right Option key is among the held ones (macOS only), for
	/// terminals that treat one side as Alt and let the other type.
	pub right_alt: bool,
}

/// The physical side of a key press, as the host reports it: which key it
/// was and what it types alone. Shortcuts match through it
/// ([`Shortcut::pressed`]); the default knows neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Physical {
	/// The key's macOS virtual key code (`kVK_*`): the key at that position
	/// of a US ANSI keyboard, whatever the layout. Every host reports its
	/// keys as these; `None` when the key has none.
	pub code:      Option<u16>,
	/// What the key types with no modifier held on the active layout (`2`
	/// for the key whose Shift types `@` or `'`); `None` when it types no
	/// character or the host cannot tell.
	pub unshifted: Option<char>,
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

/// Declares [`Cursor`] from its CSS keywords.
macro_rules! cursors {
	($($variant:ident => $name:literal,)*) => {
		/// Mouse cursors the UI can request: every CSS `cursor` keyword but
		/// `auto` (resolved to `default` or `text`), and the turned rotate
		/// cursor CSS has no keyword for.
		#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
		pub enum Cursor {
			/// `default`.
			#[default]
			Default,
			$(
				#[doc = concat!("`", $name, "`.")]
				$variant,
			)*
			/// A rotate cursor (a curved double arrow) turned this many
			/// degrees clockwise from its pose at a box's top-left corner,
			/// where its arc bulges up and left: a multiple of
			/// [`Cursor::ROTATE_STEP`] below 360 ([`Cursor::rotate`]). CSS
			/// cannot name it, so elements show it through
			/// [`Document::set_cursor`](crate::Document::set_cursor).
			Rotate(u16),
		}

		impl Cursor {
			/// Every CSS keyword cursor, `Default` first.
			pub const ALL: &[Self] = &[Self::Default, $(Self::$variant,)*];

			/// The CSS `cursor` keyword; [`Cursor::Rotate`], which has none,
			/// names `grab`, its stand-in where no rotate image can show.
			pub const fn name(self) -> &'static str {
				match self {
					Self::Default => "default",
					$(Self::$variant => $name,)*
					Self::Rotate(_) => "grab",
				}
			}

			/// The cursor a computed `cursor` keyword names; `None` for `auto`
			/// (and keywords that are not cursors).
			pub const fn from_keyword(keyword: Keyword) -> Option<Self> {
				match keyword {
					Keyword::Default => Some(Self::Default),
					$(Keyword::$variant => Some(Self::$variant),)*
					_ => None,
				}
			}
		}
	};
}

cursors! {
	None => "none",
	ContextMenu => "context-menu",
	Help => "help",
	Pointer => "pointer",
	Progress => "progress",
	Wait => "wait",
	Cell => "cell",
	Crosshair => "crosshair",
	Text => "text",
	VerticalText => "vertical-text",
	Alias => "alias",
	Copy => "copy",
	Move => "move",
	NoDrop => "no-drop",
	NotAllowed => "not-allowed",
	Grab => "grab",
	Grabbing => "grabbing",
	AllScroll => "all-scroll",
	ColResize => "col-resize",
	RowResize => "row-resize",
	NResize => "n-resize",
	EResize => "e-resize",
	SResize => "s-resize",
	WResize => "w-resize",
	NeResize => "ne-resize",
	NwResize => "nw-resize",
	SeResize => "se-resize",
	SwResize => "sw-resize",
	EwResize => "ew-resize",
	NsResize => "ns-resize",
	NeswResize => "nesw-resize",
	NwseResize => "nwse-resize",
	ZoomIn => "zoom-in",
	ZoomOut => "zoom-out",
}

impl Cursor {
	/// The angle step (degrees) [`Cursor::Rotate`] turns by: fine enough to
	/// follow a rotation smoothly, coarse enough that hosts cache every
	/// image they draw.
	pub const ROTATE_STEP: u16 = 5;

	/// The rotate cursor turned `radians` clockwise (screen axes, y down)
	/// from its top-left-corner pose, to the nearest [`Self::ROTATE_STEP`].
	#[must_use]
	pub fn rotate(radians: f64) -> Self {
		let step = f64::from(Self::ROTATE_STEP);
		let degrees = ((radians.to_degrees() / step).round() * step).rem_euclid(360.0);
		// In `0..=360` (NaN saturates to 0), so the cast is exact.
		let degrees = degrees as u16 % 360;
		Self::Rotate(degrees)
	}
}

/// The CSS keyword, or `rotate(<degrees>deg)` for [`Cursor::Rotate`] (as
/// headless `stats` reports it).
impl std::fmt::Display for Cursor {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Rotate(degrees) => write!(f, "rotate({degrees}deg)"),
			cursor => f.write_str(cursor.name()),
		}
	}
}

/// Kind of device behind a pointer event (DOM `PointerEvent.pointerType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerType {
	/// Mouse or trackpad.
	#[default]
	Mouse,
	/// Stylus.
	Pen,
	/// Finger on a touch screen: no hover, one-finger drags pan the nearest
	/// scroll container, a tap clicks, a long press opens the context menu,
	/// two fingers pinch ([`EventKind::Magnify`]) and rotate.
	Touch,
}

/// The pointer behind a pointer event and its contact details (DOM
/// `PointerEvent`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
	/// Device kind.
	pub kind:     PointerType,
	/// Id, stable while the contact lasts (DOM `pointerId`; the mouse is 1).
	pub id:       u32,
	/// Normalized pressure `0..=1` (DOM `pressure`: a mouse reports 0.5
	/// while a button is down, else 0).
	pub pressure: f32,
	/// Pen tilt from vertical in degrees, `[x, y]` (DOM `tiltX` / `tiltY`).
	pub tilt:     [f32; 2],
	/// The primary pointer of its kind (DOM `isPrimary`).
	pub primary:  bool,
	/// A pen used by its eraser end (DOM: `button` 5 on its press and
	/// release, `buttons & 32` while it touches). Its press and release are
	/// still [`PointerButton::Primary`]; `false` for other kinds.
	pub eraser:   bool,
}

impl Pointer {
	/// The mouse: id 1, no pressure or tilt.
	pub const MOUSE: Self = Self {
		kind:     PointerType::Mouse,
		id:       1,
		pressure: 0.0,
		tilt:     [0.0, 0.0],
		primary:  true,
		eraser:   false,
	};
}

/// Where the pointer of a move will probably be next ([`Event::predicted`],
/// DOM `PointerEvent.getPredictedEvents()`), as the host predicted it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerSample {
	/// Position in viewport CSS px.
	pub x:        f32,
	/// Position in viewport CSS px.
	pub y:        f32,
	/// Normalized pressure `0..=1`, as [`Pointer::pressure`].
	pub pressure: f32,
	/// Pen tilt in degrees, as [`Pointer::tilt`].
	pub tilt:     [f32; 2],
	/// When, in document time ms (like [`Event::time`]).
	pub time:     f64,
}

/// An Apple Pencil gesture ([`Pencil::gesture`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PencilGesture {
	/// A double tap on the Pencil's flat side.
	DoubleTap,
	/// A squeeze of Apple Pencil Pro; [`Event::phase`] says how far along.
	Squeeze,
}

/// What the user chose Apple Pencil gestures to do in Settings
/// (`UIPencilPreferredAction`): drawing surfaces follow it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PencilAction {
	/// Do nothing.
	#[default]
	Ignore,
	/// Switch between the current tool and the eraser.
	SwitchEraser,
	/// Switch between the current tool and the previous one.
	SwitchPrevious,
	/// Show the color palette.
	ShowColorPalette,
	/// Show the current tool's ink attributes.
	ShowInkAttributes,
	/// Show the contextual tool palette.
	ShowContextualPalette,
	/// The system runs the user's shortcut: nothing for the app to do.
	RunSystemShortcut,
}

/// An Apple Pencil gesture ([`EventKind::Pencil`], [`Event::pencil`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pencil {
	/// What the user did.
	pub gesture:   PencilGesture,
	/// What they want it to do.
	pub preferred: PencilAction,
	/// Where the Pencil hovered over the window (viewport CSS px), when the
	/// host knows; [`Event::x`] and [`Event::y`] carry it too.
	pub hover:     Option<[f32; 2]>,
}

impl Default for Pointer {
	fn default() -> Self {
		Self::MOUSE
	}
}

/// The way the fingers moved in a navigation swipe ([`EventKind::Swipe`]).
/// In left-to-right history, `Right` goes back and `Left` forward.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SwipeDirection {
	/// Fingers moved left.
	Left,
	/// Fingers moved right.
	Right,
	/// Fingers moved up.
	Up,
	/// Fingers moved down.
	Down,
}

/// What made a [`EventKind::Swipe`] ([`Event::swipe_kind`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SwipeKind {
	/// A two-finger trackpad scroll gesture nothing scrolled: Safari's back /
	/// forward swipe.
	Scroll,
	/// Fingers moving together that never scroll: three on a trackpad (two on
	/// a touch screen, [`InputEvent::FingerSwipe`]), or a discrete
	/// three-finger `swipeWithEvent:` ([`InputEvent::Swipe`]).
	Fingers,
}

/// Gesture phase of a scroll, magnify or rotate (trackpads report phases;
/// wheels and Ctrl+wheel pinches do not).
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
	/// Gesture canceled.
	Canceled,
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
	PageUp { extend: bool },
	PageDown { extend: bool },
	ScrollToStart,
	ScrollToEnd,
	DeleteBackward,
	DeleteForward,
	DeleteWordBackward,
	DeleteWordForward,
	DeleteToLineStart,
	DeleteToLineEnd,
	InsertNewline,
	InsertTab,
	Cancel,
	SelectAll,
	Copy,
	Cut,
	Paste,
	Yank,
	Undo,
	Redo,
}

/// Raw input fed to [`Ui::handle_input`] (translated from platform events by
/// the host). Positions are viewport CSS px.
#[derive(Clone, Debug, PartialEq)]
#[allow(missing_docs, reason = "variant docs describe their fields; x/y/mods are uniform")]
pub enum InputEvent {
	/// Pointer moved (viewport CSS px); `buttons` down while moving.
	PointerMove { x: f32, y: f32, pointer: Pointer, mods: Modifiers },
	/// Button pressed (a pen or finger touched down as `Primary`); `clicks`
	/// is the platform click count.
	PointerDown {
		x:       f32,
		y:       f32,
		button:  PointerButton,
		clicks:  u32,
		pointer: Pointer,
		mods:    Modifiers,
	},
	/// Button released (a pen or finger lifted).
	PointerUp {
		x:       f32,
		y:       f32,
		button:  PointerButton,
		pointer: Pointer,
		mods:    Modifiers,
	},
	/// The host took pen or touch contact `id` away; no `PointerUp` follows.
	PointerCancel { id: u32 },
	/// Pointer left the window.
	PointerLeave,
	/// Pinch: zoom by `scale` (this step's factor, `1 + magnification`)
	/// about `(x, y)`.
	Magnify { x: f32, y: f32, scale: f32, phase: ScrollPhase },
	/// Two-finger rotation by `degrees` (positive clockwise) about `(x, y)`.
	Rotate { x: f32, y: f32, degrees: f32, phase: ScrollPhase },
	/// Two-finger double tap at `(x, y)`.
	SmartMagnify { x: f32, y: f32 },
	/// Discrete swipe (three-finger `swipeWithEvent:`) at `(x, y)`.
	Swipe { x: f32, y: f32, direction: SwipeDirection },
	/// A step of three fingers moving together on a trackpad, over `(x,
	/// y)` (the pointer): `dx`/`dy` is this step's travel in trackpad points
	/// (positive: the fingers moved right / down), `phase` its course
	/// (`Began` with no travel, `Changed`s, then `Ended` when a finger lifts
	/// or `Canceled`). The document turns it into a [`EventKind::Swipe`]
	/// that follows the fingers (see [`SWIPE_DISTANCE`]).
	FingerSwipe { x: f32, y: f32, dx: f32, dy: f32, phase: ScrollPhase },
	/// Force Touch pressure while the primary button is down: `stage` 0
	/// released, 1 click, 2 force click; `pressure` within the stage.
	Pressure { x: f32, y: f32, stage: u8, pressure: f32 },
	/// An Apple Pencil gesture; `phase` is a squeeze's course (`None` for a
	/// double tap). Fired as [`EventKind::Pencil`] at the focused element.
	Pencil { pencil: Pencil, phase: ScrollPhase },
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
	/// Key pressed (`repeat` for auto-repeat) at `physical`.
	KeyDown { key: Key, mods: Modifiers, repeat: bool, physical: Physical },
	/// Key released at `physical`.
	KeyUp { key: Key, mods: Modifiers, physical: Physical },
	/// Committed text for the focused field.
	Text(String),
	/// IME marked text for the focused field (`cursor` = selected range as
	/// UTF-8 byte offsets into `text`).
	Preedit { text: String, cursor: Option<(usize, usize)> },
	/// Editing command for the focused field.
	Command(EditCommand),
	/// The host's text system moved the focused text field's selection
	/// (Apple Pencil selecting words, or picking the range the next `Text`
	/// replaces): byte offsets into its value.
	Select { anchor: usize, focus: usize },
	/// The host's text system is about to write into text field `node`
	/// (Apple Pencil writing in it): it takes focus, its caret nearest
	/// viewport `(x, y)` unless it had focus already.
	FocusField { node: NodeId, x: f32, y: f32 },
	/// Clipboard text to insert (the host answers `EditCommand::Paste` with
	/// this).
	Paste(String),
	/// The window gained or lost key focus.
	WindowFocus(bool),
	/// A system drag carrying `kinds` entered the window; the source allows
	/// `allowed`. The document's answer is [`InputState::drop_operation`]
	/// afterwards.
	DragEnter {
		x:       f32,
		y:       f32,
		kinds:   DragKinds,
		allowed: DragOps,
		mods:    Modifiers,
	},
	/// The drag moved or its modifiers changed; answer as for `DragEnter`.
	DragOver { x: f32, y: f32, allowed: DragOps, mods: Modifiers },
	/// The drag left the window or was canceled.
	DragLeave,
	/// The drag was dropped with the accepted operation `op`.
	Drop { x: f32, y: f32, data: DragData, op: DropOp },
	/// The drag out of the window ([`Document::start_drag`]) ended with the
	/// operation the target performed (`None`: canceled or rejected).
	DragEnd(Option<DropOp>),
}

/// A dispatched event, passed to handlers.
#[derive(Clone, Debug)]
pub struct Event {
	/// What happened.
	pub kind:         EventKind,
	/// The innermost node the event is about.
	pub target:       NodeId,
	/// The node whose handler is running (changes while bubbling).
	pub current:      NodeId,
	/// Pointer position in viewport CSS px (pointer and wheel events).
	pub x:            f32,
	/// Pointer position in viewport CSS px.
	pub y:            f32,
	/// Button for pointer down/up/click.
	pub button:       PointerButton,
	/// The pointer behind a pointer, click or force-click event (the mouse
	/// for others).
	pub pointer:      Pointer,
	/// Gesture phase (`Magnify`, `Rotate`, `Swipe`, a trackpad's `Wheel`).
	pub phase:        ScrollPhase,
	/// Momentum phase of a `Wheel` after the fingers lifted (the platform's
	/// or the engine's coast).
	pub momentum:     ScrollPhase,
	/// Zoom factor of this `Magnify` step (1 otherwise).
	pub scale:        f32,
	/// Rotation of this `Rotate` step in degrees, positive clockwise.
	pub rotation:     f32,
	/// The way the fingers moved (`Swipe`).
	pub swipe:        Option<SwipeDirection>,
	/// What made a `Swipe`.
	pub swipe_kind:   SwipeKind,
	/// A `Swipe`'s progress toward navigating, `0..=1`.
	pub progress:     f32,
	/// Click count (1, 2, …) for pointer down / click / dblclick.
	pub clicks:       u32,
	/// Wheel deltas in CSS px (web convention). Unlike the DOM's, a `Wheel`
	/// handler may rewrite them: the default scroll moves by what they hold
	/// after dispatch (a tab strip turning a vertical wheel sideways).
	pub delta:        [f32; 2],
	/// Whether wheel deltas are pixel-precise (trackpad).
	pub precise:      bool,
	/// Modifier keys.
	pub mods:         Modifiers,
	/// Key for key events.
	pub key:          Option<Key>,
	/// The physical key of a `KeyDown` or `KeyUp`.
	pub physical:     Physical,
	/// What the drag carries (drag events).
	pub kinds:        DragKinds,
	/// Operations the drag source allows (drag events).
	pub allowed:      DragOps,
	/// What was dropped (`Drop`).
	pub data:         Option<DragData>,
	/// What the web view reported (`WebView`).
	pub web:          Option<crate::WebEvent>,
	/// The text input (`BeforeInput`).
	pub before_input: Option<BeforeInput>,
	/// Where the pointer of a `PointerMove` will probably be next, oldest
	/// first, when the host predicted it ([`Document::set_predicted`]; DOM
	/// `getPredictedEvents()`): empty otherwise.
	pub predicted:    Vec<PointerSample>,
	/// The Apple Pencil gesture (`Pencil`).
	pub pencil:       Option<Pencil>,
	/// When it happened, in document time ms: the host's timestamp of the
	/// input behind it ([`Document::set_input_time`]), else the document
	/// clock ([`Document::now`]) when it was dispatched (synthesized and
	/// scenario input, events outside input).
	pub time:         f64,
	/// A `Scroll` that scroll anchoring made ([`crate::anchor`]): content
	/// changed above the scrollport and the offset followed it, so what
	/// shows did not move. Handlers that treat scrolls as the user's (a
	/// view unpinning from its end) ignore these.
	pub anchored:     bool,
	stopped:          bool,
	prevented:        bool,
	/// The node whose handler first called [`Event::prevent`] (the claimant
	/// of a `Swipe` `Began`).
	prevented_by:     Option<NodeId>,
	/// [`Event::keep_focus`] was called.
	focus_kept:       bool,
	/// The drop operation: the answer (`DragOver`), the accepted operation
	/// (`Drop`) or the performed one (`DragEnd`).
	drop_op:          Option<DropOp>,
	/// The node whose handler answered first ([`Event::set_drop_operation`]).
	answered:         Option<NodeId>,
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
			pointer: Pointer::MOUSE,
			phase: ScrollPhase::None,
			momentum: ScrollPhase::None,
			scale: 1.0,
			rotation: 0.0,
			swipe: None,
			swipe_kind: SwipeKind::Scroll,
			progress: 0.0,
			clicks: 0,
			delta: [0.0, 0.0],
			precise: false,
			mods: Modifiers {
				shift:     false,
				ctrl:      false,
				alt:       false,
				meta:      false,
				right_alt: false,
			},
			key: None,
			physical: Physical { code: None, unshifted: None },
			kinds: DragKinds { files: 0, text: false, urls: false },
			allowed: DragOps::NONE,
			data: None,
			web: None,
			before_input: None,
			predicted: Vec::new(),
			pencil: None,
			time: 0.0,
			anchored: false,
			stopped: false,
			prevented: false,
			prevented_by: None,
			focus_kept: false,
			drop_op: None,
			answered: None,
		}
	}

	/// The key press of a key event, for keymap matching
	/// ([`Shortcut::pressed`]); `None` for other events.
	pub fn key_press(&self) -> Option<KeyPress> {
		let key = self.key.clone()?;
		Some(KeyPress { key, mods: self.mods, physical: self.physical })
	}

	/// Answers a `DragOver` (HTML `dropEffect` plus `preventDefault`): a drop
	/// here would perform `op`; `None` rejects the drag. The deepest answering
	/// element decides: once a node's handler answered, ancestors' answers are
	/// ignored (the node's own later handlers may still change it). An
	/// operation outside [`Event::allowed`] rejects. Ignored on other events.
	pub fn set_drop_operation(&mut self, op: Option<DropOp>) {
		if self.kind == EventKind::DragOver && self.answered.is_none_or(|n| n == self.current) {
			self.answered = Some(self.current);
			self.drop_op = op;
		}
	}

	/// The drop operation: the answer so far (`DragOver`), the accepted
	/// operation (`Drop`) or what the target did (`DragEnd`; `None` when the
	/// drag was canceled or rejected).
	pub const fn drop_operation(&self) -> Option<DropOp> {
		self.drop_op
	}

	/// Stops propagation (DOM `stopPropagation`): bubbling to ancestors, or,
	/// from a capture-phase handler ([`Ui::on_capture`](crate::Ui::on_capture)),
	/// the rest of the path down to the target and back.
	pub const fn stop(&mut self) {
		self.stopped = true;
	}

	/// Suppresses the default action (DOM `preventDefault`).
	pub const fn prevent(&mut self) {
		self.prevented = true;
		if self.prevented_by.is_none() {
			self.prevented_by = Some(self.current);
		}
	}

	/// Keeps focus where it is through a primary `PointerDown`'s default
	/// action, which would otherwise move it to the nearest focusable
	/// ancestor of the target (or blur): the press still places a caret or
	/// starts a document selection, unlike [`Event::prevent`]. For content
	/// whose keys belong to an element a handler focused (a terminal's
	/// surfaces, whose keys go to its program). Ignored on other events.
	pub const fn keep_focus(&mut self) {
		self.focus_kept = true;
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
	pub value:         String,
	/// Caret byte offset into `value`.
	pub caret:         usize,
	/// Selection anchor byte offset (`== caret` when collapsed).
	pub anchor:        usize,
	/// IME composition in progress, shown at `caret`.
	pub preedit:       Option<Preedit>,
	/// Horizontal scroll of an `<input>`'s text in CSS px (keeps the caret
	/// visible; a `<textarea>` scrolls as a scroll container instead).
	pub scroll_x:      f32,
	/// Document time (ms) of the last caret move; blink phase starts there.
	pub caret_epoch:   f64,
	/// Document time (ms) of the last scroll of this container (overlay
	/// scrollbar fade).
	pub last_scroll:   f64,
	/// Rubber-band displacement of a scroll container's content past its
	/// scroll range `[x, y]` in CSS px, in scroll-offset terms (negative past
	/// the start, positive past the end): a touch pan stretching past an edge,
	/// or momentum overshooting one, until it springs back. Paint only
	/// ([`crate::Node::painted_scroll`]); the scroll offset stays in range.
	pub overscroll:    [f32; 2],
	/// Undo history (text fields that were edited).
	history:           Option<Box<field::History>>,
	/// Paragraph x a textarea's caret keeps across consecutive Up/Down moves.
	goal_x:            Option<f32>,
	/// Typing replaces the grapheme after the caret
	/// ([`Document::set_input_overwrite`]).
	overwrite:         bool,
	/// The host's input method is off while this text input is focused
	/// ([`Document::set_ime`]).
	ime_off:           bool,
	/// Counts value changes (spelling results carry the generation they were
	/// computed for).
	generation:        u64,
	/// Spelling marks (text fields that were spell-checked).
	spelling:          Option<Box<spelling::FieldSpelling>>,
	/// Atoms: byte ranges of `value` edited as one unit, sorted and disjoint
	/// ([`Document::insert_input_atom`]).
	atoms:             Vec<Range<usize>>,
	/// The edit context (elements given one with
	/// [`Document::set_edit_context`]).
	pub(crate) edit:   Option<Box<edit::EditState>>,
	/// The cursor shown over the element in place of its computed `cursor`
	/// ([`Document::set_cursor`]).
	pub(crate) cursor: Option<Cursor>,
}

/// IME marked text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preedit {
	/// Marked text.
	pub text:   String,
	/// Selected range inside the marked text, in bytes.
	pub cursor: Option<(usize, usize)>,
}

/// A document text selection between two text positions, in the order the
/// user made it (`anchor` may follow `focus`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
	/// Where the selection started.
	pub anchor: TextPos,
	/// Where it currently ends.
	pub focus:  TextPos,
}

/// A selection an element draws in content it paints itself.
///
/// Such a selection (a painted terminal's cells) stands in for the document
/// selection while it holds ([`Document::claim_selection`]): [`selection_text`]
/// and [`selection_rects`] read it, so copying takes it, and the next document
/// selection or [`Document::clear_selection`] releases it.
pub trait PaintedSelection {
	/// The selected text, as copying takes it (empty: nothing selected).
	fn text(&self) -> String;
	/// The viewport rects (CSS px) the selection covers where it shows.
	fn rects(&self, doc: &Document) -> Vec<gfx::Rect>;
	/// Another selection replaced it or it was cleared: drop the highlight.
	fn release(&self, doc: &mut Document);
}

/// The system edit menu of a document.
///
/// The system edit menu a document asks the host to show
/// ([`Document::show_edit_menu`]): a touch's long press in a text field
/// ([`touch`]) or on selected text. Its items reach the document as the
/// [`EditCommand`]s they name; iOS shows it (`UIEditMenuInteraction`), other
/// hosts drop it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct EditMenu {
	/// What the menu points at, `[x, y, w, h]` in viewport CSS px (the
	/// caret, the selection): it shows beside it, never over it.
	pub rect:       [f32; 4],
	/// Copy is offered (something is selected).
	pub copy:       bool,
	/// Cut is offered (something editable is selected).
	pub cut:        bool,
	/// Paste is offered (an editable field; the host adds it only while
	/// the clipboard holds text).
	pub paste:      bool,
	/// Select All is offered (there is more to select).
	pub select_all: bool,
}

/// Document-wide input state (hovered chain, pressed node, focus, capture,
/// cursor, tooltip, gestures, touch).
#[derive(Default)]
pub struct InputState {
	/// Cursor the host should show.
	pub cursor:         Cursor,
	/// The tooltip to draw now: shown once the pointer rested
	/// [`TOOLTIP_DELAY_MS`] on an element with a `title` (see [`Tooltip`]).
	pub tooltip:        Option<Tooltip>,
	/// Rest timer, warm and dismissed state behind `tooltip`.
	tip:                tooltip::TooltipTimer,
	/// Press, key, scroll, blur and drag dismissals of hover UI so far
	/// ([`InputState::dismissals`]).
	dismissals:         u64,
	/// Caret rect `[x, y, w, h]` in viewport CSS px of the focused text field
	/// (for IME).
	pub caret:          Option<[f32; 4]>,
	/// The focused element.
	pub focused:        Option<NodeId>,
	/// Current document text selection.
	pub selection:      Option<Selection>,
	/// The painted selection standing in for `selection`
	/// ([`Document::claim_selection`]).
	painted:            Option<Rc<dyn PaintedSelection>>,
	/// Text for the host to put on the clipboard (set by copy/cut; the host
	/// takes it).
	pub copied:         Option<String>,
	/// The HTML flavor of `copied`, set with it by a rich copy (rendered
	/// Markdown, a table); the host takes both, and drops this one alone.
	pub copied_html:    Option<String>,
	/// A view's selected text for the system primary selection (what a middle
	/// click pastes in other apps); the host takes it: Linux owns `PRIMARY`
	/// with it, other platforms drop it.
	pub primary:        Option<String>,
	/// A middle-click paste request: the host reads the primary selection and
	/// delivers it to the focused edit context exactly like a paste, at its
	/// caret (platforms without a primary selection ignore it).
	pub paste_primary:  bool,
	/// A view took typing: the host hides the system pointer until the mouse
	/// moves (where the platform does so while typing), then takes this.
	pub hide_pointer:   bool,
	/// A finger or pen tapped (its press clicked): hosts with a software
	/// keyboard bring it up for the focused field then, not when a touch
	/// pans or long-presses; the host takes this.
	pub tapped:         Option<PointerType>,
	/// The edit menu to show ([`Document::show_edit_menu`]); the host takes
	/// this.
	pub edit_menu:      Option<EditMenu>,
	/// The text field whose edit menu was asked for last, until a press, key
	/// or the next command: Select All from it shows the menu again
	/// ([`assist::field_menu`]).
	menu_field:         Option<NodeId>,
	/// The drag out of the window requested with [`Document::start_drag`],
	/// until its `DragEnd`.
	drag_out:           Option<DragOut>,
	/// The system drag over the document.
	dropping:           Option<drag::Dropping>,
	/// Deepest hovered element.
	hovered:            Option<NodeId>,
	/// The generated `::before`/`::after` box of `hovered` under the pointer
	/// (its own `cursor` applies).
	hovered_pseudo:     Option<NodeId>,
	/// Elements with `:hover`, deepest first.
	hover_chain:        Vec<NodeId>,
	/// Elements with `:active`, deepest first.
	active_chain:       Vec<NodeId>,
	/// Elements with `:focus-within`, deepest first.
	focus_chain:        Vec<NodeId>,
	/// The pressed button, while down.
	press:              Option<Press>,
	/// The selection or scrollbar drag in progress, while the primary
	/// button is down.
	drag:               Option<Drag>,
	/// Document time of the last selection drag autoscroll step, while the
	/// pointer is past a scrollable edge ([`autoscroll`]).
	autoscroll_at:      Option<f64>,
	/// The scroll container whose overlay scrollbar the pointer is over or
	/// drags ([`scrollbar`]).
	bar:                Option<NodeId>,
	/// Last pointer position in the window.
	pointer:            Option<[f32; 2]>,
	/// Nodes whose box or subtree moved or restyled (`false`), or whose
	/// content scrolled or children changed (`true`), since hover was last
	/// hit-tested ([`InputState::moved`], [`InputState::moved_inside`]).
	moved:              Vec<(NodeId, bool)>,
	/// More nodes moved than `moved` keeps: anything under the pointer may
	/// have.
	moved_all:          bool,
	/// Scratch of [`crate::paint::shows_moves`].
	moved_seen:         rustc_hash::FxHashSet<NodeId>,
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
	/// Caret opacity last painted.
	caret_alpha:        f32,
	/// Caret cycle shared by painting and scheduling.
	caret_animation:    CaretAnimation,
	/// The key press an open IME composition kept from handlers
	/// (`keys::down`), until the next input other than the IME's commit and
	/// commands: handed to them if the IME passes it back as a command.
	ime_key:            Option<KeyPress>,
	/// The host's timestamp of the input being handled (document time ms),
	/// until [`Ui::handle_input`] returns.
	time:               Option<f64>,
	/// The host's predicted samples of the pointer move being handled
	/// ([`Document::set_predicted`]), until [`Ui::handle_input`] returns.
	predicted:          Vec<PointerSample>,
	/// Events raised by default actions and document calls, awaiting delivery.
	pending:            VecDeque<Event>,
	/// Recently scrolled boxes whose overlay scrollbars are fading.
	scrolling:          SmallVec<[NodeId; 4]>,
	/// The box a trackpad scroll gesture latched onto.
	latch:              Option<NodeId>,
	/// The element the Wheel events of the trackpad scroll gesture go to.
	wheel_target:       Option<NodeId>,
	/// The mouse-wheel transaction under way (see `scroll::wheel_target`).
	wheel_ticks:        Option<scroll::Ticks>,
	/// Document time (ms) of the last Wheel event: hover holds still while
	/// the scroll goes on ([`HOVER_HOLD_MS`]).
	wheel_at:           Option<f64>,
	/// Running smooth scrolls.
	smooth:             SmallVec<[smooth::Animation; 2]>,
	/// Critically damped discrete mouse-wheel glides.
	wheels:             SmallVec<[wheel_smooth::Animation; 2]>,
	/// User scrolls of scroll-snap containers awaiting their end.
	snaps:              SmallVec<[snap::Pending; 2]>,
	/// Engine-driven momentum and overscroll springs of touch pans.
	motions:            SmallVec<[momentum::Motion; 1]>,
	/// Engine-driven momentum of trackpad scrolls.
	kinetic:            kinetic::Kinetic,
	/// The elements holding the phased magnify and rotate gestures.
	gestures:           gesture::Latches,
	/// The navigation swipe the trackpad scroll gesture may turn into.
	swipe:              swipe::Track,
	/// The navigation swipe three fingers on the trackpad are making.
	fingers:            swipe::Fingers,
	/// Two fingers scroll on the trackpad: a phased precise scroll gesture
	/// moved and has not ended (three touches meanwhile are no swipe).
	two_fingers:        bool,
	/// Touch contacts and what they are doing.
	touch:              touch::TouchState,
	/// The selection's endpoints in tree order.
	ordered:            Option<(TextPos, TextPos)>,
	/// The text caret is not painted (screenshots).
	caret_hidden:       bool,
	/// The spelling checker and the fields awaiting a check.
	spelling:           spelling::SpellState,
}

impl InputState {
	/// Stops one container's pending discrete wheel travel.
	pub(crate) fn cancel_wheel(&mut self, node: NodeId) {
		let before = self.wheels.len();
		self.wheels.retain(|a| a.node != node);
		if self.wheels.len() != before {
			self.snaps.retain(|p| p.node != node);
		}
	}

	/// Whether the text caret is hidden (see [`Document::set_caret_hidden`]).
	pub const fn caret_hidden(&self) -> bool {
		self.caret_hidden
	}

	/// The button held down since a pointer press the document saw, until
	/// its release (drivers synthesize the release when a native loop, such
	/// as a context menu or a window drag, swallows it).
	pub fn pressed(&self) -> Option<PointerButton> {
		self.press.map(|press| press.button)
	}

	/// The pointer behind the press [`InputState::pressed`] reports and its
	/// last position in viewport CSS px (the press point, updated by its
	/// moves; drivers synthesize a swallowed touch release there).
	pub fn pressed_pointer(&self) -> Option<(Pointer, [f32; 2])> {
		self.press.map(|press| (press.pointer, press.pos))
	}

	/// The last pointer position in viewport CSS px (`None` after the
	/// pointer left the window).
	pub const fn pointer(&self) -> Option<[f32; 2]> {
		self.pointer
	}

	/// The scroll container whose overlay scrollbar the pointer is over or
	/// drags; paint shows it fully meanwhile.
	pub const fn bar(&self) -> Option<NodeId> {
		self.bar
	}

	/// Document time (ms) the tooltip the pointer rests on shows at, while
	/// one is pending (drivers wake for it).
	pub const fn tooltip_due(&self) -> Option<f64> {
		self.tip.due()
	}

	/// Whether hover UI shows at once at document time `now`: a tooltip
	/// shows, or one hid less than [`TOOLTIP_WARM_MS`] ago.
	pub fn tooltip_warm(&self, now: f64) -> bool {
		self.tooltip.is_some() || now < self.tip.warm_until()
	}

	/// The deepest hovered element (`None` while the pointer is out of the
	/// window; touches hover nothing).
	pub const fn hovered(&self) -> Option<NodeId> {
		self.hovered
	}

	/// How many times hover UI was dismissed so far: by a press, key,
	/// scroll, window blur or drag, which hide a tooltip. Hover UI drawn
	/// by a view (a hover card) closes when this moves.
	pub const fn dismissals(&self) -> u64 {
		self.dismissals
	}

	/// Document time (ms) a held touch opens the context menu at
	/// ([`LONG_PRESS_MS`] after it touched down), while one is pending
	/// (drivers wake for it; [`crate::run_callbacks`] fires it).
	pub const fn long_press_due(&self) -> Option<f64> {
		self.touch.long_press_due()
	}

	/// Whether a press extends the document text selection: a mouse drag
	/// from a press on text, or a finger whose long press selected text.
	/// Views that pan under a finger leave its moves to the selection.
	pub const fn selecting_text(&self) -> bool {
		matches!(self.drag, Some(Drag::Text { .. }))
	}

	/// Whether the fingers of the touch sequence in progress go to the
	/// document as pointers of their own rather than pinching: the first
	/// finger landed where `touch-action` allows no `pinch-zoom` (`none`,
	/// `pan-x`, …), or while another pointer held a press. Hosts that
	/// recognize multi-finger gestures themselves (iOS) deliver further
	/// fingers raw while this holds.
	pub fn raw_touches(&self) -> bool {
		self.touch.raw()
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

	/// Turns the host's input method (IME) off for text field or edit context
	/// `node`, or back on (the default). While `node` is focused and it is
	/// off, no input method composes: keys type what the keyboard layout has
	/// on them. Drivers hand the focused element's choice to the host with
	/// its caret.
	pub fn set_ime(&mut self, node: NodeId, on: bool) {
		self.node_mut(node).input.ime_off = !on;
	}

	/// Whether text input `node` takes the input method
	/// ([`Self::set_ime`]).
	pub fn ime(&self, node: NodeId) -> bool {
		!self.node(node).input.ime_off
	}

	/// Stamps the input the next [`Ui::handle_input`] feeds with the host's
	/// timestamp `ms` (document time: the host's event clock mapped onto
	/// the document timeline): its events and those it raises carry it as
	/// [`Event::time`]. Without it they carry the document clock.
	pub const fn set_input_time(&mut self, ms: f64) {
		self.input.time = Some(ms);
	}

	/// Hands the next [`Ui::handle_input`], a pointer move, the host's
	/// predictions of where that pointer goes next (oldest first): its
	/// `PointerMove` events carry them as [`Event::predicted`].
	pub fn set_predicted(&mut self, samples: Vec<PointerSample>) {
		self.input.predicted = samples;
	}

	/// Asks the host to show the system edit menu `menu` (replacing one it
	/// shows); hosts without one drop it. A chosen item arrives as its
	/// [`EditCommand`].
	pub const fn show_edit_menu(&mut self, menu: EditMenu) {
		self.input.edit_menu = Some(menu);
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

/// A primary-button pointer drag: extending a selection or moving a
/// scrollbar thumb.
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
	/// Moving the overlay scrollbar thumb of scroll container `node` along
	/// `axis` (0 horizontal, 1 vertical), held `grab` CSS px from its start.
	Thumb {
		/// The scroll container.
		node: NodeId,
		/// The bar's axis.
		axis: usize,
		/// Where along the thumb the pointer holds it.
		grab: f32,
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
	/// The capture target's removal was reported
	/// ([`EventKind::LostPointerCapture`]).
	lost:     bool,
	/// Which button.
	button:   PointerButton,
	/// Platform click count of the press.
	clicks:   u32,
	/// The pointer that pressed.
	pointer:  Pointer,
	/// Its last position (viewport CSS px).
	pos:      [f32; 2],
	/// A handler prevented the `PointerDown` or a `PointerMove`: the document
	/// handles the drag (a touch does not pan).
	claimed:  bool,
	/// The release clicks nothing (a prevented force click, a touch that
	/// moved past the slop or long-pressed).
	no_click: bool,
	/// The press reached Force Touch stage 2 ([`EventKind::ForceClick`]
	/// fired).
	forced:   bool,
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

/// Sets or clears `flag` on `node`, restyling it when it changed and some
/// selector tests the flag on an element like it.
fn set_flag(doc: &mut Document, node: NodeId, flag: ElementState, on: bool) {
	let state = &mut doc.node_mut(node).state;
	if state.contains(flag) == on {
		return;
	}
	state.set(flag, on);
	if doc.styles.tests_state(doc.node(node), flag) {
		doc.mark_style(node);
	} else {
		doc.changed(node);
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
	let chain: Chain = node.map_or_else(Chain::new, |n| doc.inclusive_ancestors(n).collect());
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
	select::Bounds::new(doc)?.range_in(doc, text)
}

/// The document selection as text (DOM `getSelection().toString()`).
///
/// Text nodes in tree order, a line break between lines, a blank line
/// around paragraphs, headings, quotes, code blocks, tables and top-level
/// lists, a list item's marker (`::marker`, or an item's `::before`) on its
/// first line, nested items indented by their parents' markers, table cells
/// tab-separated with a row per line,
/// and the `data-copy` text of a spanned `img` or `svg` (a formula's TeX);
/// a claimed [`PaintedSelection`]'s text instead; empty when nothing is
/// selected.
pub fn selection_text(doc: &crate::Document) -> String {
	select::text(doc)
}

/// The viewport rectangles (CSS px, through transforms and scrolling) the
/// document selection highlights, in document order (a claimed
/// [`PaintedSelection`]'s rects instead); empty when nothing is selected.
pub fn selection_rects(doc: &crate::Document) -> Vec<gfx::Rect> {
	select::rects(doc)
}

/// Whether `node` can take focus (see [`Document::focus`]).
pub(crate) fn focusable(doc: &Document, node: NodeId) -> bool {
	focus::focusable(doc, node)
}

/// The user-scrollable range of `node`: the maximum offset `[left, top]` and
/// which axes the user may scroll (`overflow: auto | scroll`); `None` unless
/// it is a scroll container with something to scroll.
pub(crate) fn scroll_range(doc: &Document, node: NodeId) -> Option<([f32; 2], [bool; 2])> {
	scroll::scroller(doc, node).map(|s| (s.max, s.user))
}

/// The color the focused field's caret paints in: `caret-color`, else the
/// text color.
pub(crate) fn caret_color(style: &crate::ComputedStyle) -> stencil_color::Rgba {
	match style.get(crate::css::Property::CaretColor) {
		crate::css::Value::Color(c) => *c,
		_ => style.color(crate::css::Property::Color),
	}
}

/// Advances time-based input state (touch momentum and overscroll springs,
/// discrete wheel glides, scroll-snap settles, smooth scrolls, selection drag
/// autoscroll, caret blink, overlay scrollbar fade, the tooltip delay). Returns
/// whether another frame is needed for it (the
/// caret blink, the tooltip delay and the long press are timers instead:
/// [`caret_due`], [`InputState::tooltip_due`], [`InputState::long_press_due`]).
pub(crate) fn tick(doc: &mut crate::Document) -> bool {
	if let Some(focused) = doc.input.focused
		&& (!doc.contains(focused) || !doc.is_attached(focused))
	{
		focus::set_focus(doc, None, focus::FocusType::Script);
	}
	tooltip::tick(doc);
	let moving = momentum::tick(doc) || kinetic::running(doc);
	let wheeling = wheel_smooth::tick(doc);
	let settling = snap::tick(doc);
	let smoothing = smooth::tick(doc);
	let autoscrolling = autoscroll::tick(doc);
	let fading = scroll::tick(doc);
	let mut caret_fading = false;
	if let Some(node) = focus::focused_field(doc) {
		// A caret move or value change outside `handle_input` (script value,
		// focus) is brought into view here.
		let follow = std::mem::take(&mut doc.input.reveal);
		if follow {
			doc.flush();
		}
		field::reveal(doc, node, follow);
		caret_fading = caret::tick(doc, node);
	} else if focus::edit_context(doc).is_none() {
		// A focused edit context keeps the caret its app reported.
		doc.input.caret = None;
	}
	moving || wheeling || settling || smoothing || autoscrolling || fading || caret_fading
}

/// Scroll anchoring moved `node`'s offset by `delta` ([`crate::anchor`]):
/// its running smooth scroll, wheel glide and snap tracking move with it, so
/// they land on the content they were heading for, and an anchored Scroll
/// event is queued.
pub(crate) fn anchored(doc: &mut Document, node: NodeId, delta: [f32; 2]) {
	smooth::shift(doc, node, delta);
	wheel_smooth::shift(doc, node, delta);
	snap::shift(doc, node, delta);
	let mut event = Event::new(EventKind::Scroll, node);
	event.anchored = true;
	doc.input.pending.push_back(event);
}

/// Runs the document's due input timers — the long press of a held touch —
/// steps the engine's trackpad momentum ([`kinetic`]) and delivers events
/// queued outside input handling (Scroll events of momentum, snap and smooth
/// scrolls; Focus/Blur from document calls). Returns whether a handler ran.
/// Called by [`crate::run_callbacks`].
pub(crate) fn run_due<A: 'static>(app: &mut A, ui_of: UiOf<A>) -> bool {
	let mut ran = kinetic::run(app, ui_of, &crate::paint::hits);
	let doc: &mut Document = ui_of(app);
	if doc
		.input
		.touch
		.long_press_due()
		.is_some_and(|due| due <= doc.now)
	{
		ran |= touch::long_press(app, ui_of);
	}
	dispatch::flush_pending(app, ui_of) || ran
}

/// Hit testing used by [`handle`]: viewport point → the topmost nodes taking
/// the pointer and the wheel there.
type HitTest<'a> = &'a dyn Fn(&Document, f32, f32) -> Hits;

/// Moved nodes [`InputState::moved`] keeps; beyond, the next hover update
/// hit-tests wherever the pointer is.
const MAX_MOVED: usize = 1024;

/// How long (ms) after a Wheel event hover holds still: content scrolling
/// under a still pointer flips `:hover` (and fires enter and leave) once
/// the scroll pauses, not on every frame of it, as browsers do.
const HOVER_HOLD_MS: f64 = 100.0;

/// How long (ms) a mouse-wheel transaction waits for its next tick before
/// ending: the ticks of one scroll keep the element the first one hit (see
/// `scroll::wheel_target`), as Chrome's 500 ms wheel latching does
/// (Firefox waits 1.5 s).
const WHEEL_TICKS_MS: f64 = 500.0;

impl InputState {
	/// `node`'s box or subtree moved or changed (layout moved it or it
	/// restyled): the next [`Ui::update_hover`] hit-tests again if the
	/// pointer is where the subtree may paint.
	pub(crate) fn moved(&mut self, node: NodeId) {
		self.note((node, false));
	}

	/// What `node` holds moved (its content scrolled or its children
	/// changed): the next [`Ui::update_hover`] hit-tests again if the pointer
	/// is where its descendants may paint (inside it when it clips).
	pub(crate) fn moved_inside(&mut self, node: NodeId) {
		self.note((node, true));
	}

	/// Notes `change` for the next [`Ui::update_hover`].
	fn note(&mut self, change: (NodeId, bool)) {
		if self.moved_all || self.moved.last() == Some(&change) {
			return;
		}
		if self.moved.len() < MAX_MOVED {
			self.moved.push(change);
		} else {
			self.moved.clear();
			self.moved_all = true;
		}
	}

	/// Hover is up to date with every move so far.
	fn hover_settled(&mut self) {
		self.moved.clear();
		self.moved_all = false;
	}

	/// While a scroll holds hover still at document time `now`
	/// ([`HOVER_HOLD_MS`]), when it lets go. Accessibility geometry holds
	/// with it ([`crate::Document::accessibility_pending`]).
	pub(crate) fn hover_held(&self, now: f64) -> Option<f64> {
		self
			.wheel_at
			.map(|at| at + HOVER_HOLD_MS)
			.filter(|&until| now < until)
	}
}

/// [`Ui::update_hover`] with an injectable hit test. Only what moved,
/// scrolled, restyled or changed children where the pointer is invalidates
/// its target (and the hovered element leaving the document); a repaint
/// alone (such as a caret blink) skips the hit test, and so does a blurred
/// window until it is key again, and a wheel scroll until it pauses
/// ([`HOVER_HOLD_MS`]).
fn update_hover<A: 'static>(app: &mut A, ui_of: UiOf<A>, hit_test: HitTest<'_>) -> bool {
	let doc: &mut Document = ui_of(app);
	let Some(pos) = doc.input.pointer else {
		// Entering again hit-tests afresh.
		doc.input.hover_settled();
		return false;
	};
	let input = &doc.input;
	if input.press.is_some() || input.window_blurred || (input.moved.is_empty() && !input.moved_all)
	{
		return false;
	}
	// A drag released beyond the window's edge leaves the pointer there
	// (no exit follows): what moved waits for it to come back.
	let [w, h] = doc.viewport;
	if pos[0] < 0.0 || pos[1] < 0.0 || pos[0] > w || pos[1] > h {
		return false;
	}
	if let Some(until) = input.hover_held(doc.now) {
		// What moved waits for the scroll to pause.
		doc.wake_at(until);
		return false;
	}
	let mut seen = std::mem::take(&mut doc.input.moved_seen);
	let input = &doc.input;
	let stale = input.moved_all
		|| input.hovered.is_some_and(|h| !doc.is_attached(h))
		|| crate::paint::shows_moves(doc, &input.moved, pos, &mut seen);
	doc.input.moved_seen = seen;
	doc.input.hover_settled();
	if !stale {
		return false;
	}
	let hit = pointer::target(doc, hit_test(doc, pos[0], pos[1]).pointer);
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
	// A drag the document carries turns its pointer's input into the events
	// a system drag would bring.
	if let Some(events) = drag::carry(ui_of(app), &event) {
		let mut ran = false;
		for event in events {
			ran |= handle(app, ui_of, event, hit_test);
		}
		return ran;
	}
	// Hit testing reads laid-out inline spans: DOM changed since the last frame
	// (app code run by a wake or an earlier event) would leave them naming
	// removed nodes.
	let doc: &mut Document = ui_of(app);
	doc.flush();
	if !doc.smooth_scroll || doc.reduced_motion {
		// Resolve a preference change before an interaction can cancel the
		// previously accepted travel.
		wheel_smooth::tick(doc);
	}
	let hit = |app: &mut A, x: f32, y: f32| {
		let doc: &mut Document = ui_of(app);
		pointer::target(doc, hit_test(doc, x, y).pointer)
	};
	// Input starting at a point first dismisses the popups it falls outside
	// of ([`Ui::light_dismiss`]); their closing changed the DOM, so it hits
	// again.
	let hit_dismissing = |app: &mut A, x: f32, y: f32| {
		let target = hit(app, x, y);
		if !dismiss::outside(app, ui_of, |_| target) {
			return target;
		}
		ui_of(app).flush();
		hit(app, x, y)
	};
	let starts = |phase: ScrollPhase| matches!(phase, ScrollPhase::None | ScrollPhase::Began);
	if matches!(event, InputEvent::PointerDown { .. } | InputEvent::Wheel { .. })
		&& kinetic::stop(app, ui_of, hit_test)
	{
		// The handlers of its end may have changed the DOM.
		ui_of(app).flush();
	}
	match &event {
		InputEvent::PointerDown { .. }
		| InputEvent::Wheel { .. }
		| InputEvent::Magnify { .. }
		| InputEvent::Rotate { .. }
		| InputEvent::Swipe { .. }
		| InputEvent::FingerSwipe { phase: ScrollPhase::Began, .. }
		| InputEvent::KeyDown { .. }
		| InputEvent::WindowFocus(false)
		| InputEvent::DragEnter { .. } => tooltip::dismiss(ui_of(app)),
		InputEvent::PointerLeave => tooltip::clear(ui_of(app)),
		_ => {},
	}
	// Only a command right after it can come from a field's edit menu.
	if matches!(
		event,
		InputEvent::PointerDown { .. } | InputEvent::KeyDown { .. } | InputEvent::Text(_)
	) {
		ui_of(app).input.menu_field = None;
	}
	// A key the IME kept waits through the IME's answer to it (preedit,
	// commit, the key passed back as a command), nothing else.
	if !matches!(event, InputEvent::Preedit { .. } | InputEvent::Text(_) | InputEvent::Command(_)) {
		ui_of(app).input.ime_key = None;
	}
	let handled = match event {
		InputEvent::PointerMove { x, y, pointer, mods } => {
			let target = hit(app, x, y);
			// The hit is fresh: hover is up to date with the flushed layout.
			ui_of(app).input.hover_settled();
			scroll::end_ticks(ui_of(app), Some([x, y]));
			let p = pointer::PointerInput {
				pos: [x, y],
				button: PointerButton::Primary,
				clicks: 0,
				pointer,
				mods,
			};
			if touch::takes(ui_of(app), &p, false) {
				touch::moved(app, ui_of, target, p)
			} else {
				let ran = pointer::moved(app, ui_of, target, p);
				tooltip::moved(ui_of(app));
				ran
			}
		},
		InputEvent::PointerDown { x, y, button, clicks, pointer, mods } => {
			let target = hit_dismissing(app, x, y);
			scroll::end_ticks(ui_of(app), None);
			if let Some(target) = target {
				wheel_smooth::cancel_path(ui_of(app), target);
			}
			let p = pointer::PointerInput { pos: [x, y], button, clicks, pointer, mods };
			if touch::takes(ui_of(app), &p, true) {
				touch::down(app, ui_of, target, p, &hit)
			} else {
				pointer::down(app, ui_of, target, p)
			}
		},
		InputEvent::PointerUp { x, y, button, pointer, mods } => {
			let target = hit(app, x, y);
			let p = pointer::PointerInput { pos: [x, y], button, clicks: 0, pointer, mods };
			if touch::takes(ui_of(app), &p, false) {
				touch::up(app, ui_of, target, p)
			} else {
				pointer::up(app, ui_of, target, p)
			}
		},
		InputEvent::PointerCancel { id } => touch::cancel(app, ui_of, id),
		InputEvent::PointerLeave => pointer::leave(app, ui_of),
		InputEvent::Magnify { x, y, scale, phase } => {
			let target = if starts(phase) {
				hit_dismissing(app, x, y)
			} else {
				hit(app, x, y)
			};
			gesture::magnify(app, ui_of, target, [x, y], scale, phase)
		},
		InputEvent::Rotate { x, y, degrees, phase } => {
			let target = if starts(phase) {
				hit_dismissing(app, x, y)
			} else {
				hit(app, x, y)
			};
			gesture::rotate(app, ui_of, target, [x, y], degrees, phase)
		},
		InputEvent::SmartMagnify { x, y } => {
			let target = hit_dismissing(app, x, y);
			gesture::smart_magnify(app, ui_of, target, [x, y])
		},
		InputEvent::Swipe { x, y, direction } => {
			let target = hit(app, x, y);
			swipe::discrete(app, ui_of, target, [x, y], direction)
		},
		InputEvent::FingerSwipe { x, y, dx, dy, phase } => {
			let target = hit(app, x, y);
			swipe::fingers(app, ui_of, target, [x, y], [dx, dy], phase)
		},
		InputEvent::Pressure { x, y, stage, pressure } => {
			gesture::pressure(app, ui_of, [x, y], stage, pressure)
		},
		InputEvent::Pencil { pencil, phase } => gesture::pencil(app, ui_of, pencil, phase),
		InputEvent::Wheel { x, y, dx, dy, precise, phase, momentum, mods } => {
			if momentum == ScrollPhase::None
				&& starts(phase)
				&& dismiss::outside(app, ui_of, |app| hit(app, x, y))
			{
				ui_of(app).flush();
			}
			let scale = ui_of(app).wheel_scale;
			let delta = [dx * scale, dy * scale];
			let wheel = scroll::Wheel { pos: [x, y], delta, precise, phase, momentum, mods };
			// Latched events skip the hit test (see `scroll::wheel`).
			let ran = scroll::wheel(app, ui_of, |doc| hit_test(doc, x, y), wheel);
			kinetic::track(ui_of(app), &wheel);
			ran
		},
		InputEvent::KeyDown { key, mods, physical, .. } => {
			keys::down(app, ui_of, key, mods, physical)
		},
		InputEvent::KeyUp { key, mods, physical } => keys::up(app, ui_of, key, mods, physical),
		InputEvent::Text(text) => keys::text(app, ui_of, text, false),
		InputEvent::Paste(text) => keys::text(app, ui_of, text, true),
		InputEvent::Preedit { text, cursor } => keys::preedit(app, ui_of, Preedit { text, cursor }),
		InputEvent::Command(command) => keys::command(app, ui_of, command),
		InputEvent::Select { anchor, focus } => host_text::select(ui_of(app), anchor, focus),
		InputEvent::FocusField { node, x, y } => host_text::focus_field(ui_of(app), node, [x, y]),
		InputEvent::WindowFocus(focused) => {
			let doc: &mut Document = ui_of(app);
			doc.input.window_blurred = !focused;
			focus::update_visible(doc);
			if let Some(node) = doc.focused() {
				doc.mark_paint(node);
			}
			!focused && swipe::blurred(app, ui_of)
		},
		InputEvent::DragEnter { x, y, kinds, allowed, mods } => {
			let target = hit(app, x, y);
			drag::enter(app, ui_of, target, [x, y], kinds, allowed, mods)
		},
		InputEvent::DragOver { x, y, allowed, mods } => {
			let target = hit(app, x, y);
			drag::over(app, ui_of, target, [x, y], allowed, mods)
		},
		InputEvent::DragLeave => drag::leave(app, ui_of),
		InputEvent::Drop { x, y, data, op } => drag::drop(app, ui_of, [x, y], data, op),
		InputEvent::DragEnd(op) => drag::end(app, ui_of, op),
	};
	dispatch::flush_pending(app, ui_of);
	let doc: &mut Document = ui_of(app);
	doc.input.time = None;
	doc.input.predicted.clear();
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
	/// consumed it. Keys are the exception while a text field or an edit
	/// context is focused: only [`Event::prevent`] or a default action
	/// consumes a `KeyDown`, so unhandled keys reach the host's text input
	/// system (which answers with [`InputEvent::Text`] /
	/// [`InputEvent::Command`]). Text, preedit and paste are consumed when a
	/// field or an edit context is focused; editing commands when the field
	/// applied them or the edit context's handler prevented them.
	pub fn handle_input(app: &mut A, ui_of: fn(&mut A) -> &mut Self, event: InputEvent) -> bool {
		handle(app, ui_of, event, &crate::paint::hits)
	}

	/// Re-hit-tests the last pointer position after content moved under a
	/// stationary pointer (Blink's hover update after the frame lifecycle):
	/// flips `:hover` and fires `PointerLeave` / `PointerEnter` for the change,
	/// without a `PointerMove`. Call once per frame after [`Document::update`]
	/// (layout current). Skipped while the pointer is outside the window (or
	/// beyond its edge, where a drag released), a button is down (capture)
	/// or the window is not key, and when nothing moved, scrolled, restyled
	/// or changed children where the pointer is since the last hit test
	/// (outside the overflow clip of the nearest clipping ancestor of every
	/// such change) while the hovered element stays in the document, and
	/// held while a wheel scroll goes on (a wake-up asks
	/// for the frame it pauses in). Returns whether the hovered element
	/// changed (style is flushed again then; the caller should request another
	/// frame).
	pub fn update_hover(app: &mut A, ui_of: fn(&mut A) -> &mut Self) -> bool {
		update_hover(app, ui_of, &crate::paint::hits)
	}

	/// Delivers events queued outside [`Ui::handle_input`] (Focus/Blur from
	/// [`Document::focus`] / [`Document::blur`] called by app code). Returns
	/// whether any handler ran.
	pub fn dispatch_pending(app: &mut A, ui_of: fn(&mut A) -> &mut Self) -> bool {
		dispatch::flush_pending(app, ui_of)
	}

	/// Clicks `node` (DOM `el.click()`): a Click with `clicks == 0`, as a
	/// keyboard activation sends, through its handlers. Returns whether any
	/// ran.
	pub fn click(app: &mut A, ui_of: fn(&mut A) -> &mut Self, node: NodeId) -> bool {
		dispatch::dispatch(app, ui_of, &mut Event::new(EventKind::Click, node))
	}
}
