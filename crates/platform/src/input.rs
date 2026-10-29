//! Input vocabulary delivered to [`App::event`](crate::App::event), shared by
//! every host.

use std::path::PathBuf;

use stencil_color::Rgba;

use crate::{
	Accelerator, DialogId, DialogResult, DragData, DragKinds, DragOps, DropOp, Point, PowerEvent,
	Rect, WebViewEvent, WebViewId,
};

/// Mouse cursor shapes the app can request through
/// [`Host::set_cursor`](crate::Host::set_cursor): the CSS `cursor` keywords,
/// and a turned rotate cursor ([`Cursor::Rotate`]).
///
/// A host without a matching system cursor shows the closest one (see each
/// host's mapping; the web passes the keyword through and draws the rotate
/// cursor as an SVG `url()`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Cursor {
	/// Default arrow.
	#[default]
	Arrow,
	/// No cursor (CSS `none`).
	Hidden,
	/// A context menu is available.
	ContextMenu,
	/// Help is available.
	Help,
	/// Pointing hand (links, buttons).
	Pointer,
	/// Busy in the background; the app still takes input.
	Progress,
	/// Busy; input is not taken.
	Wait,
	/// A cell or set of cells can be selected.
	Cell,
	/// Crosshair for precise picking.
	Crosshair,
	/// I-beam over editable or selectable text.
	Text,
	/// I-beam for vertical text.
	VerticalText,
	/// Dropping makes an alias or shortcut.
	Alias,
	/// Dropping copies.
	Copy,
	/// Something is moved.
	Move,
	/// Dropping is not possible here.
	NoDrop,
	/// Circle-slash: the action is not allowed here.
	NotAllowed,
	/// Open hand: something can be dragged.
	Grab,
	/// Closed hand: something is being dragged.
	Grabbing,
	/// Scrolls in any direction.
	AllScroll,
	/// A vertical divider (column edge) moves left or right.
	ColResize,
	/// A horizontal divider (row edge) moves up or down.
	RowResize,
	/// The top edge moves.
	NResize,
	/// The right edge moves.
	EResize,
	/// The bottom edge moves.
	SResize,
	/// The left edge moves.
	WResize,
	/// The top-right corner moves.
	NeResize,
	/// The top-left corner moves.
	NwResize,
	/// The bottom-right corner moves.
	SeResize,
	/// The bottom-left corner moves.
	SwResize,
	/// A left or right edge moves either way.
	EwResize,
	/// A top or bottom edge moves either way.
	NsResize,
	/// The top-right or bottom-left corner moves either way.
	NeswResize,
	/// The top-left or bottom-right corner moves either way.
	NwseResize,
	/// Magnifier with a plus.
	ZoomIn,
	/// Magnifier with a minus.
	ZoomOut,
	/// A curved double arrow turned this many degrees clockwise from its
	/// pose at a box's top-left corner (where its arc bulges up and left):
	/// something rotates. Desktop hosts draw it at the display's scale and
	/// cache each angle they draw, so callers keep to a few angles
	/// (stencil-ui's whole 5° steps).
	Rotate(u16),
}

impl Cursor {
	/// The CSS `cursor` keyword, which the web host sets as is and Linux
	/// cursor themes (Adwaita, Breeze, …) name their cursors after.
	pub const fn keyword(self) -> &'static str {
		match self {
			Self::Arrow => "default",
			Self::Hidden => "none",
			Self::ContextMenu => "context-menu",
			Self::Help => "help",
			Self::Pointer => "pointer",
			Self::Progress => "progress",
			Self::Wait => "wait",
			Self::Cell => "cell",
			Self::Crosshair => "crosshair",
			Self::Text => "text",
			Self::VerticalText => "vertical-text",
			Self::Alias => "alias",
			Self::Copy => "copy",
			Self::Move => "move",
			Self::NoDrop => "no-drop",
			Self::NotAllowed => "not-allowed",
			Self::Grab => "grab",
			Self::Grabbing => "grabbing",
			Self::AllScroll => "all-scroll",
			Self::ColResize => "col-resize",
			Self::RowResize => "row-resize",
			Self::NResize => "n-resize",
			Self::EResize => "e-resize",
			Self::SResize => "s-resize",
			Self::WResize => "w-resize",
			Self::NeResize => "ne-resize",
			Self::NwResize => "nw-resize",
			Self::SeResize => "se-resize",
			Self::SwResize => "sw-resize",
			Self::EwResize => "ew-resize",
			Self::NsResize => "ns-resize",
			Self::NeswResize => "nesw-resize",
			Self::NwseResize => "nwse-resize",
			Self::ZoomIn => "zoom-in",
			Self::ZoomOut => "zoom-out",
			// No keyword: the stand-in where no image can show.
			Self::Rotate(_) => "grab",
		}
	}
}

/// Mouse button that triggered a pointer press or release.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MouseButton {
	/// Primary button.
	Left,
	/// Secondary button (control-click is reported as `Left` with `ctrl`).
	Right,
	/// Middle button / wheel click.
	Middle,
	/// Back side button (X1, `BTN_SIDE`, AppKit button 3).
	Back,
	/// Forward side button (X2, `BTN_EXTRA`, AppKit button 4).
	Forward,
}

/// Keyboard modifier state attached to input events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
	/// Shift is held.
	pub shift:     bool,
	/// Control is held (the Windows/Super key on non-Apple web platforms).
	pub ctrl:      bool,
	/// Option (Alt) is held.
	pub alt:       bool,
	/// Command is held (Ctrl on non-Apple web platforms: the shortcut key).
	pub cmd:       bool,
	/// The right Option key is among the held ones (`NX_DEVICERALTKEYMASK`),
	/// so a terminal can treat only one side as Alt; macOS only, `false`
	/// elsewhere. Accelerators ignore it.
	pub right_alt: bool,
}

/// The active keyboard layout's input source id (`com.apple.keylayout.US`,
/// …), read from Text Input Sources on every call. `None` off macOS and off
/// the main thread, which the API requires.
#[cfg_attr(
	not(target_os = "macos"),
	expect(clippy::missing_const_for_fn, reason = "the macOS body reads Text Input Sources")
)]
pub fn keyboard_layout() -> Option<String> {
	#[cfg(target_os = "macos")]
	{
		crate::mac::keyboard_layout()
	}
	#[cfg(not(target_os = "macos"))]
	{
		None
	}
}

/// Kind of device behind a pointer event (DOM `PointerEvent.pointerType`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PointerKind {
	/// A mouse, trackpad or anything else driving the system cursor.
	#[default]
	Mouse,
	/// A stylus on a tablet or pen display.
	Pen,
	/// A finger on a touch screen.
	Touch,
}

/// The pointer a pointer event comes from and its contact details (DOM
/// `PointerEvent`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
	/// Device kind.
	pub kind:     PointerKind,
	/// Id, stable while the contact lasts (DOM `pointerId`): 1 for the
	/// mouse; touches and pens carry the host's ids.
	pub id:       u32,
	/// Normalized pressure `0..=1` (DOM `pressure`); 0 for a mouse (the
	/// engine reports DOM's 0.5 while a button is down).
	pub pressure: f32,
	/// Pen tilt from vertical in degrees, `[x, y]` in `-90..=90` (DOM
	/// `tiltX` / `tiltY`); zero for other kinds.
	pub tilt:     [f32; 2],
	/// The primary pointer of its kind: the mouse, the pen, the first finger
	/// down (DOM `isPrimary`).
	pub primary:  bool,
	/// A pen is used by its eraser end (DOM: `button` 5 on the press and
	/// release, `buttons & 32` while it touches): a flipped tablet pen
	/// (macOS `NSPointingDeviceType.eraser` from its proximity event,
	/// Windows `PEN_FLAG_ERASER` / `PEN_FLAG_INVERTED`). The press itself is
	/// still reported as [`MouseButton::Left`]. `false` for other kinds.
	pub eraser:   bool,
}

impl Pointer {
	/// The mouse (and trackpad): id 1, no pressure or tilt.
	pub const MOUSE: Self = Self {
		kind:     PointerKind::Mouse,
		id:       1,
		pressure: 0.0,
		tilt:     [0.0, 0.0],
		primary:  true,
		eraser:   false,
	};
}

/// Where a pointer will probably be, beside the move being delivered: one
/// of [`Host::predicted`](crate::Host::predicted)'s samples (DOM
/// `PointerEvent.getPredictedEvents()`; iOS `predictedTouchesForTouch:`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerSample {
	/// Position in view points.
	pub pos:      Point,
	/// Normalized pressure `0..=1`, as [`Pointer::pressure`].
	pub pressure: f32,
	/// Pen tilt from vertical in degrees, as [`Pointer::tilt`].
	pub tilt:     [f32; 2],
	/// When, in seconds on [`Host::now`](crate::Host::now)'s clock (like
	/// [`Host::event_time`](crate::Host::event_time)).
	pub time:     f64,
}

/// An Apple Pencil gesture ([`Event::Pencil`], `UIPencilInteraction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PencilGesture {
	/// The user double-tapped the Pencil's flat side.
	DoubleTap,
	/// The user squeezed Apple Pencil Pro (phased).
	Squeeze,
}

/// What the user chose Apple Pencil gestures to do in Settings
/// (`UIPencilPreferredAction`): apps should follow it.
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
	/// The system runs the user's shortcut; the app does nothing.
	RunSystemShortcut,
}

/// Direction the fingers moved in a discrete trackpad swipe
/// ([`Event::Swipe`]). Moving right goes back in left-to-right history.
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

/// Gesture phase (`NSEventPhase`) of a scroll, magnify or rotate event, used
/// for both the finger phase and a scroll's momentum phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ScrollPhase {
	/// Not part of a gesture (classic wheel) or no momentum.
	#[default]
	None,
	/// The gesture (or momentum) started.
	Began,
	/// The gesture (or momentum) continued.
	Changed,
	/// The gesture (or momentum) ended normally.
	Ended,
	/// The gesture (or momentum) was canceled.
	Canceled,
	/// Fingers touched the trackpad; a gesture may begin.
	MayBegin,
}

/// Logical key of a [`Event::Key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
	/// A printable key; the character is `charactersIgnoringModifiers` (Shift
	/// still applies, so ⇧⌘Z reports `'Z'`).
	Char(char),
	/// Return or keypad Enter.
	Enter,
	/// Escape.
	Escape,
	/// Tab.
	Tab,
	/// Delete-backward (the key labeled "delete").
	Backspace,
	/// Forward delete.
	Delete,
	/// Left arrow.
	Left,
	/// Right arrow.
	Right,
	/// Up arrow.
	Up,
	/// Down arrow.
	Down,
	/// Home.
	Home,
	/// End.
	End,
	/// Page Up.
	PageUp,
	/// Page Down.
	PageDown,
	/// Space bar.
	Space,
	/// Anything else (function keys, bare modifiers from `flagsChanged:`),
	/// carrying the hardware `keyCode` (`kVK_*`; the web maps DOM `code` to
	/// it, `u16::MAX` when macOS has no such key).
	Other(u16),
}

/// Text-editing command resolved by AppKit's key bindings
/// (`doCommandBySelector:`) or the Edit menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EditCommand {
	/// Caret one character left.
	MoveLeft {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret one character right.
	MoveRight {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret one line up.
	MoveUp {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret one line down.
	MoveDown {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret to the previous word boundary.
	MoveWordLeft {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret to the next word boundary.
	MoveWordRight {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret to the start of the line (also paragraph start).
	MoveLineStart {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret to the end of the line (also paragraph end).
	MoveLineEnd {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret to the start of the document.
	MoveDocStart {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret to the end of the document.
	MoveDocEnd {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret a page up (AppKit `pageUp:`, `scrollPageUp:`; ⇞).
	PageUp {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Caret a page down (AppKit `pageDown:`, `scrollPageDown:`; ⇟).
	PageDown {
		/// Extend the selection instead of collapsing it.
		extend: bool,
	},
	/// Scroll to the document's start (AppKit `scrollToBeginningOfDocument:`;
	/// Home on a Mac).
	ScrollToStart,
	/// Scroll to the document's end (AppKit `scrollToEndOfDocument:`; End on
	/// a Mac).
	ScrollToEnd,
	/// Delete the character (or selection) before the caret.
	DeleteBackward,
	/// Delete the character (or selection) after the caret.
	DeleteForward,
	/// Delete back to the previous word boundary.
	DeleteWordBackward,
	/// Delete forward to the next word boundary.
	DeleteWordForward,
	/// Delete back to the start of the line (⌘⌫).
	DeleteToLineStart,
	/// Delete forward to the end of the line (AppKit `deleteToEndOfLine:`,
	/// `deleteToEndOfParagraph:`; ⌘⌦).
	DeleteToLineEnd,
	/// Insert a line break / submit.
	InsertNewline,
	/// Insert a tab / move focus.
	InsertTab,
	/// Escape / cancel.
	Cancel,
	/// Select everything.
	SelectAll,
	/// Copy the selection.
	Copy,
	/// Cut the selection.
	Cut,
	/// Paste the clipboard.
	Paste,
	/// Insert what the last line kills deleted (AppKit `yank:`, ⌃Y).
	Yank,
	/// Undo.
	Undo,
	/// Redo.
	Redo,
}

/// Input and environment notifications delivered to
/// [`App::event`](crate::App::event). Positions are in view points with a
/// top-left origin.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
	/// A mouse button went down, or a pen or finger touched the surface
	/// (reported as [`MouseButton::Left`]).
	PointerDown {
		/// Pointer position.
		pos:     Point,
		/// Button pressed.
		button:  MouseButton,
		/// Click count (1 single, 2 double, …): AppKit's, or counted by the
		/// web host with AppKit's default interval.
		clicks:  u32,
		/// Which pointer, and its contact details.
		pointer: Pointer,
		/// Modifier state.
		mods:    Modifiers,
	},
	/// A mouse button was released, or a pen or finger lifted.
	PointerUp {
		/// Pointer position.
		pos:     Point,
		/// Button released.
		button:  MouseButton,
		/// Which pointer, and its contact details.
		pointer: Pointer,
		/// Modifier state.
		mods:    Modifiers,
	},
	/// The pointer moved (hover or drag; a touch only moves while down).
	PointerMove {
		/// Pointer position.
		pos:     Point,
		/// Any mouse button is currently held (a pen or finger in contact).
		pressed: bool,
		/// Which pointer, and its contact details.
		pointer: Pointer,
		/// Modifier state.
		mods:    Modifiers,
	},
	/// The system took pen or touch contact `id` away (DOM `pointercancel`:
	/// an OS gesture, palm rejection, capture lost); no `PointerUp` follows.
	PointerCancel {
		/// The canceled [`Pointer::id`].
		id: u32,
	},
	/// The pointer left the view.
	PointerLeave,
	/// Wheel or trackpad scroll, in points, DOM `WheelEvent` sign convention:
	/// positive `dy` scrolls toward the end (content moves up). Non-precise
	/// wheel line deltas are multiplied by 40 like Chrome.
	Scroll {
		/// Pointer position.
		pos:      Point,
		/// Horizontal delta.
		dx:       f64,
		/// Vertical delta.
		dy:       f64,
		/// Pixel-precise (trackpad / Magic Mouse) deltas.
		precise:  bool,
		/// Finger phase.
		phase:    ScrollPhase,
		/// Momentum (inertia) phase.
		momentum: ScrollPhase,
		/// Modifier state.
		mods:     Modifiers,
	},
	/// Trackpad pinch; `delta` is the `NSEvent.magnification` increment (on
	/// the web and Windows, derived from Ctrl+wheel, which browsers and
	/// precision touchpads report pinches as, without phases).
	Magnify {
		/// Pointer position.
		pos:   Point,
		/// Scale increment (0.1 = +10%).
		delta: f64,
		/// Gesture phase (`None`: a phaseless Ctrl+wheel step).
		phase: ScrollPhase,
	},
	/// Trackpad two-finger rotation (`rotateWithEvent:`).
	Rotate {
		/// Pointer position.
		pos:     Point,
		/// Rotation increment in degrees, positive clockwise on screen.
		degrees: f64,
		/// Gesture phase.
		phase:   ScrollPhase,
	},
	/// Trackpad two-finger double tap (`smartMagnifyWithEvent:`): zoom to
	/// or out of the content under the pointer.
	SmartMagnify {
		/// Pointer position.
		pos: Point,
	},
	/// Discrete trackpad swipe (`swipeWithEvent:`: three-finger swipes when
	/// the user set "swipe between pages" to them). Interactive two-finger
	/// navigation swipes arrive as horizontal [`Event::Scroll`] gestures the
	/// document turns into swipes itself.
	Swipe {
		/// Pointer position.
		pos:       Point,
		/// The way the fingers moved.
		direction: SwipeDirection,
	},
	/// Three fingers moving together on the trackpad (macOS: tracked from
	/// its `NSTouch`es), for gestures that follow the fingers: `Began` with
	/// no travel when the third finger lands, `Changed` steps, then `Ended`
	/// when one lifts or `Canceled` when a fourth lands, the system takes
	/// the touches or a mouse button goes down (three-finger drag: the
	/// fingers then move the pointer, and no swipe starts while one is down).
	FingerSwipe {
		/// Pointer position.
		pos:   Point,
		/// This step's travel across the trackpad in points (positive: the
		/// fingers moved right).
		dx:    f64,
		/// This step's travel in points (positive: the fingers moved down,
		/// toward the user).
		dy:    f64,
		/// Gesture phase.
		phase: ScrollPhase,
	},
	/// Force Touch trackpad pressure (`pressureChangeWithEvent:`) while the
	/// primary button is down: `stage` 1 is a click, 2 a force click.
	Pressure {
		/// Pointer position.
		pos:      Point,
		/// Pressure stage: 0 released, 1 click, 2 force click.
		stage:    u8,
		/// Pressure within the stage, `0..=1`.
		pressure: f32,
	},
	/// An Apple Pencil gesture (iOS `UIPencilInteraction`): a double tap on
	/// its side, or a squeeze of Apple Pencil Pro, with the action the user
	/// prefers for it.
	Pencil {
		/// What the user did.
		gesture:   PencilGesture,
		/// A squeeze's phase (`Began`, `Changed`, `Ended`, `Canceled`);
		/// `None` for a double tap.
		phase:     ScrollPhase,
		/// What the user chose the gesture to do in Settings.
		preferred: PencilAction,
		/// Where the Pencil hovered over the view when it happened (Apple
		/// Pencil hover), when the system knows.
		pos:       Option<Point>,
	},
	/// A completed system Back gesture or navigation-button press (Android).
	/// Unlike Escape, this is app navigation, not a key for a focused program.
	/// Returning false lets the host offer its usual dismissal fallback.
	Back,
	/// Raw key transition, delivered before text input and menus.
	Key {
		/// Logical key.
		key:       Key,
		/// The physical key: its `kVK_*` code (the key at that position of
		/// a US ANSI keyboard, whatever the layout); `None` when macOS has
		/// no such key.
		code:      Option<u16>,
		/// What the key types with no modifier held on the active layout
		/// (`characters(byApplyingModifiers: [])`: `2` for the key whose
		/// Shift types `@` or `'`); `None` when it types no character (named,
		/// function and modifier keys) or the host cannot tell.
		unshifted: Option<char>,
		/// `NSEvent.characters` (empty for modifier-only transitions).
		chars:     String,
		/// Modifier state.
		mods:      Modifiers,
		/// Auto-repeat.
		repeat:    bool,
		/// `true` for key down, `false` for key up.
		down:      bool,
	},
	/// Committed text (typing or IME commit) for the focused text field.
	Text(String),
	/// IME composition (marked) text; empty `text` ends the composition.
	/// `cursor` is the IME's selected range as UTF-8 byte offsets into `text`.
	Preedit {
		/// Marked text.
		text:   String,
		/// Selected byte range inside `text`.
		cursor: Option<(usize, usize)>,
	},
	/// Editing command from key bindings or the Edit menu.
	Command(EditCommand),
	/// The text system moved the focused text field's selection (Apple
	/// Pencil selecting words, or picking the range its next
	/// [`Event::Text`] replaces): byte offsets into the
	/// [`TextField::text`](crate::TextField::text) it last got.
	SelectText {
		/// Where the selection starts.
		anchor: usize,
		/// Where it ends (the caret).
		focus:  usize,
	},
	/// The system asks which text fields in `rect` (view points) take
	/// handwriting (Apple Pencil about to write there): answer with
	/// [`Host::set_text_fields`](crate::Host::set_text_fields) while
	/// handling it; no answer means none, and the pencil stays a pointer.
	FindTextFields {
		/// Where the pencil is.
		rect: Rect,
	},
	/// The user started writing in text field `id` (from the last answer to
	/// [`Event::FindTextFields`]): focus it, its caret nearest `at` unless it
	/// already had focus. The text follows as [`Event::Text`].
	FocusTextField {
		/// The field's [`TextFieldFrame::id`](crate::TextFieldFrame::id).
		id: u64,
		/// Where the writing started, view points.
		at: Point,
	},
	/// The window became (`true`) or stopped being (`false`) key; on the web,
	/// the canvas gained or lost keyboard focus.
	WindowFocus(bool),
	/// The window will enter (`true`) or exit (`false`) full screen; on the
	/// web, the canvas became or stopped being the fullscreen element.
	Fullscreen(bool),
	/// The effective appearance (web: `prefers-color-scheme`) changed.
	Appearance {
		/// Dark Aqua (web: the dark color scheme) is in effect.
		dark: bool,
	},
	/// The Reduce Motion accessibility setting changed.
	ReduceMotion(bool),
	/// The Reduce Transparency accessibility setting changed.
	ReduceTransparency(bool),
	/// The Increase Contrast accessibility setting changed.
	IncreaseContrast(bool),
	/// The Differentiate Without Color accessibility setting changed.
	DifferentiateWithoutColor(bool),
	/// The window's frame origin changed (macOS `windowDidMove:`).
	WindowMoved,
	/// The user asked to close the window: the compositor's close button or
	/// shortcut, or the Close role (Linux), the close button or `performClose:`
	/// (macOS `windowShouldClose:`), the close button, Alt+F4, the taskbar's
	/// Close window or the Close role (Windows `WM_CLOSE`). Unconsumed, the
	/// window closes after the event; consume it to keep the window open. The
	/// other hosts close their windows without asking.
	CloseRequested,
	/// A menu [`Action`](crate::Action) was chosen (from the window's menu
	/// bar, a context menu, the Dock or tray menu, or by its accelerator):
	/// its [`id`](crate::Action::id).
	Menu(String),
	/// The context menu opened by
	/// [`Host::popup_menu`](crate::Host::popup_menu) closed, after its
	/// [`Event::Menu`] when an item was chosen.
	MenuClosed,
	/// The window's tray icon was clicked ([`Tray`](crate::Tray): any click
	/// without a menu; on Windows, a left click).
	TrayClick,
	/// An assistive technology started (`true`) or stopped (`false`) reading
	/// the window. While active, the app keeps the window's accessibility
	/// tree current through
	/// [`Host::update_accessibility`](crate::Host::update_accessibility);
	/// the first update after activation must be a complete tree.
	AccessibilityActive(bool),
	/// An assistive technology asked for an action on a node of the window's
	/// accessibility tree (press, focus, scroll, set value, …).
	AccessibilityAction(accesskit::ActionRequest),
	/// A system drag (files, text or URLs from another app, or this app's own
	/// [`Host::start_drag`](crate::Host::start_drag)) entered the view.
	/// Answer with [`Host::set_drop_operation`](crate::Host::set_drop_operation)
	/// while handling it; no answer rejects the drag here.
	DragEnter {
		/// Pointer position.
		pos:     Point,
		/// What the drag carries.
		kinds:   DragKinds,
		/// Operations the source allows.
		allowed: DragOps,
		/// Modifier state (⌥ asks for a copy, ⌘ a move, ⌥⌘ a link on macOS).
		mods:    Modifiers,
	},
	/// The drag moved over the view or its modifiers changed; answer as for
	/// [`Event::DragEnter`].
	DragOver {
		/// Pointer position.
		pos:     Point,
		/// Operations the source allows.
		allowed: DragOps,
		/// Modifier state.
		mods:    Modifiers,
	},
	/// The drag left the view or was canceled over it.
	DragLeave,
	/// The drag was dropped on the view with the operation last accepted.
	Drop {
		/// Pointer position.
		pos:  Point,
		/// What was dropped.
		data: DragData,
		/// The accepted operation.
		op:   DropOp,
	},
	/// A drag started with [`Host::start_drag`](crate::Host::start_drag)
	/// ended: the operation the target performed, `None` when it was
	/// canceled or rejected.
	DragEnded(Option<DropOp>),
	/// A dialog opened by this window closed with its answer.
	Dialog {
		/// The id its `Host` call returned.
		id:     DialogId,
		/// The answer.
		result: DialogResult,
	},
	/// A notification this window posted was clicked.
	NotificationClicked {
		/// Its [`Notification::id`](crate::Notification::id).
		id:     String,
		/// The action button's id, `None` for the notification itself.
		action: Option<String>,
	},
	/// The system asked the app to open files (Finder "Open With", files
	/// dropped on the Dock icon, file associations on macOS); delivered to
	/// the key (or first) window.
	OpenFiles(Vec<PathBuf>),
	/// The system asked the app to open a URL of a scheme it registered
	/// (macOS `CFBundleURLTypes`); delivered to the key (or first) window.
	OpenUrl(String),
	/// Another launch of the app handed over its command line
	/// ([`single_instance`](crate::single_instance)); delivered to the key
	/// (or first) window.
	SecondInstance {
		/// Its arguments, without the program name.
		args: Vec<String>,
		/// Its working directory.
		cwd:  PathBuf,
	},
	/// A global shortcut this window registered was pressed.
	GlobalShortcut(Accelerator),
	/// The user typed or scrolled anywhere on the system while this window
	/// had the global input monitor on (`Host::set_input_monitor`).
	GlobalInput(crate::GlobalInput),
	/// The system slept, woke, locked or unlocked; delivered to every window.
	Power(PowerEvent),
	/// The system accent color changed (straight-alpha sRGB); delivered to
	/// every window.
	AccentColor(Rgba),
	/// Displays were connected, removed, rearranged or rescaled; delivered to
	/// every window.
	DisplaysChanged,
	/// A share started by [`Host::share`](crate::Host::share) or a
	/// [`MenuItem::Share`](crate::MenuItem::Share) row ended: the service
	/// that shared (`com.apple.share.Mail.compose`, `Messages`, …; the web
	/// and Windows report `share`), `None` when canceled or failed.
	ShareFinished(Option<String>),
	/// A web view of this window
	/// ([`Host::create_webview`](crate::Host::create_webview)) reported
	/// something.
	WebView {
		/// The id its `Host` call returned.
		id:    WebViewId,
		/// What happened.
		event: WebViewEvent,
	},
}

/// Chrome's pixels-per-line for non-precise wheel deltas on macOS.
#[cfg(not(any(windows, target_os = "linux", target_os = "ios")))]
pub const LINE_PIXELS: f64 = 40.0;

/// Virtual key codes (`kVK_*` from Carbon's `Events.h`): the codes
/// [`Key::Other`] carries on every host.
#[allow(dead_code, reason = "each host maps a different subset")]
pub mod vk {
	use super::Key;

	pub const RETURN: u16 = 36;
	pub const TAB: u16 = 48;
	pub const SPACE: u16 = 49;
	pub const DELETE: u16 = 51;
	pub const ESCAPE: u16 = 53;
	pub const RIGHT_COMMAND: u16 = 54;
	pub const COMMAND: u16 = 55;
	pub const SHIFT: u16 = 56;
	pub const CAPS_LOCK: u16 = 57;
	pub const OPTION: u16 = 58;
	pub const CONTROL: u16 = 59;
	pub const RIGHT_SHIFT: u16 = 60;
	pub const RIGHT_OPTION: u16 = 61;
	pub const RIGHT_CONTROL: u16 = 62;
	pub const FUNCTION: u16 = 63;
	pub const F17: u16 = 64;
	pub const KEYPAD_ENTER: u16 = 76;
	pub const F18: u16 = 79;
	pub const F19: u16 = 80;
	pub const F20: u16 = 90;
	pub const F5: u16 = 96;
	pub const F6: u16 = 97;
	pub const F7: u16 = 98;
	pub const F3: u16 = 99;
	pub const F8: u16 = 100;
	pub const F9: u16 = 101;
	pub const F11: u16 = 103;
	pub const F13: u16 = 105;
	pub const F16: u16 = 106;
	pub const F14: u16 = 107;
	pub const F10: u16 = 109;
	pub const CONTEXT_MENU: u16 = 110;
	pub const F12: u16 = 111;
	pub const F15: u16 = 113;
	pub const HELP: u16 = 114;
	pub const HOME: u16 = 115;
	pub const PAGE_UP: u16 = 116;
	pub const FORWARD_DELETE: u16 = 117;
	pub const F4: u16 = 118;
	pub const END: u16 = 119;
	pub const F2: u16 = 120;
	pub const PAGE_DOWN: u16 = 121;
	pub const F1: u16 = 122;
	pub const LEFT: u16 = 123;
	pub const RIGHT: u16 = 124;
	pub const DOWN: u16 = 125;
	pub const UP: u16 = 126;
	/// No macOS key matches the key.
	pub const UNKNOWN: u16 = u16::MAX;

	/// `kVK_F1`–`kVK_F20`, indexed by the F-key number minus one.
	pub const FUNCTION_KEYS: [u16; 20] =
		[F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20];

	/// `kVK_ISO_Section`: the extra key of ISO keyboards, left of Z.
	pub const ISO_SECTION: u16 = 0x0a;

	/// The US ANSI layout's printable keys: the character typed without and
	/// with Shift, and the key's `kVK_ANSI_*` code.
	pub const ANSI: [(char, char, u16); 47] = [
		('a', 'A', 0x00),
		('s', 'S', 0x01),
		('d', 'D', 0x02),
		('f', 'F', 0x03),
		('h', 'H', 0x04),
		('g', 'G', 0x05),
		('z', 'Z', 0x06),
		('x', 'X', 0x07),
		('c', 'C', 0x08),
		('v', 'V', 0x09),
		('b', 'B', 0x0b),
		('q', 'Q', 0x0c),
		('w', 'W', 0x0d),
		('e', 'E', 0x0e),
		('r', 'R', 0x0f),
		('y', 'Y', 0x10),
		('t', 'T', 0x11),
		('1', '!', 0x12),
		('2', '@', 0x13),
		('3', '#', 0x14),
		('4', '$', 0x15),
		('6', '^', 0x16),
		('5', '%', 0x17),
		('=', '+', 0x18),
		('9', '(', 0x19),
		('7', '&', 0x1a),
		('-', '_', 0x1b),
		('8', '*', 0x1c),
		('0', ')', 0x1d),
		(']', '}', 0x1e),
		('o', 'O', 0x1f),
		('u', 'U', 0x20),
		('[', '{', 0x21),
		('i', 'I', 0x22),
		('p', 'P', 0x23),
		('l', 'L', 0x25),
		('j', 'J', 0x26),
		('\'', '"', 0x27),
		('k', 'K', 0x28),
		(';', ':', 0x29),
		('\\', '|', 0x2a),
		(',', '<', 0x2b),
		('/', '?', 0x2c),
		('n', 'N', 0x2d),
		('m', 'M', 0x2e),
		('.', '>', 0x2f),
		('`', '~', 0x32),
	];

	/// The US ANSI key typing `ch`, shifted or not: its code and what it
	/// types alone (`@` → `(0x13, '2')`).
	pub fn ansi_key(ch: char) -> Option<(u16, char)> {
		ANSI
			.iter()
			.find(|&&(base, shifted, _)| base == ch || shifted == ch)
			.map(|&(base, _, code)| (code, base))
	}

	/// What US ANSI key `code` types alone.
	pub fn ansi_char(code: u16) -> Option<char> {
		ANSI
			.iter()
			.find(|&&(.., at)| at == code)
			.map(|&(base, ..)| base)
	}

	/// `key` as menu accelerators and the Edit-menu and clipboard chords read
	/// it: where the layout types a letter of a non-Latin alphabet (Cyrillic,
	/// Greek, …), the character US ANSI key `code` types alone (upper case
	/// where Shift made the letter so), so Ctrl+С copies on a Russian layout;
	/// any other key as is. Apps read their shortcuts the same way
	/// (`stencil_ui::KeyPress::latin_key`).
	pub fn latin_key(key: Key, code: Option<u16>) -> Key {
		let Key::Char(c) = key else {
			return key;
		};
		// Letters outside the Latin blocks; Latin letters with diacritics
		// (`é`, `ü`, `ı`) and dead keys' accents keep their own reading.
		let latin = matches!(
			c,
			'\0'..='\u{36f}'
				| '\u{1e00}'..='\u{1eff}'
				| '\u{2c60}'..='\u{2c7f}'
				| '\u{a720}'..='\u{a7ff}'
				| '\u{ab30}'..='\u{ab6f}'
				| '\u{ff21}'..='\u{ff5a}'
		);
		match code.and_then(ansi_char) {
			Some(us) if c.is_alphabetic() && !latin => Key::Char(if c.is_uppercase() {
				us.to_ascii_uppercase()
			} else {
				us
			}),
			_ => key,
		}
	}

	/// The physical key and unshifted character a US ANSI keyboard reports
	/// for a press of `key` ([`Event::Key`](crate::Event::Key)'s `code` and
	/// `unshifted`): for synthesized presses, which name keys by what they
	/// type (`@` is ⇧2).
	pub fn us_physical(key: Key) -> (Option<u16>, Option<char>) {
		let code = match key {
			Key::Char(ch) => {
				return ansi_key(ch).map_or((None, None), |(code, base)| (Some(code), Some(base)));
			},
			Key::Space => return (Some(SPACE), Some(' ')),
			Key::Enter => RETURN,
			Key::Escape => ESCAPE,
			Key::Tab => TAB,
			Key::Backspace => DELETE,
			Key::Delete => FORWARD_DELETE,
			Key::Left => LEFT,
			Key::Right => RIGHT,
			Key::Up => UP,
			Key::Down => DOWN,
			Key::Home => HOME,
			Key::End => END,
			Key::PageUp => PAGE_UP,
			Key::PageDown => PAGE_DOWN,
			Key::Other(UNKNOWN) => return (None, None),
			Key::Other(code) => code,
		};
		(Some(code), None)
	}
}

/// Byte offset in `text` of the UTF-16 code unit index `index` (clamped).
/// Wayland's input method speaks UTF-8 offsets: Linux has no use for it.
#[cfg(not(all(target_os = "linux", not(test))))]
pub fn utf16_to_byte(text: &str, index: usize) -> usize {
	let mut units = 0;
	for (byte, ch) in text.char_indices() {
		if units >= index {
			return byte;
		}
		units += ch.len_utf16();
	}
	text.len()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn non_latin_letters_read_as_their_us_keys_for_chords() {
		// Russian: Ctrl+С on US C copies, Ctrl+Shift+М on US V pastes.
		assert_eq!(vk::latin_key(Key::Char('с'), Some(0x08)), Key::Char('c'));
		assert_eq!(vk::latin_key(Key::Char('М'), Some(0x09)), Key::Char('V'));
		assert_eq!(vk::latin_key(Key::Char('х'), Some(0x21)), Key::Char('['));
		// Latin layouts and keys without a US key keep their own reading.
		assert_eq!(vk::latin_key(Key::Char('a'), Some(0x0c)), Key::Char('a'), "AZERTY A on US Q");
		assert_eq!(vk::latin_key(Key::Char('ü'), Some(0x21)), Key::Char('ü'));
		assert_eq!(vk::latin_key(Key::Char('с'), None), Key::Char('с'));
		assert_eq!(vk::latin_key(Key::Enter, Some(0x24)), Key::Enter);
	}

	#[test]
	fn utf16_offsets_map_to_char_boundaries() {
		let text = "a😀b";
		assert_eq!(utf16_to_byte(text, 0), 0);
		assert_eq!(utf16_to_byte(text, 1), 1);
		assert_eq!(utf16_to_byte(text, 3), 5);
		assert_eq!(utf16_to_byte(text, 9), text.len());
	}
}
