//! The scenario DSL every [`App`](crate::App) speaks, shared with the Chrome
//! reference harness (`tools/ref/scenario.ts`).
//!
//! One command per line, `#` starts a comment, double-quoted strings may
//! contain spaces and `\"` / `\\` / `\n` (newline) / `\t` (tab) escapes. The
//! grammar, argument rules and error messages mirror the harness so a script
//! fails the same way on both sides.
//!
//! [`Op`]s are the harness's own commands (viewport, time, input, shots);
//! every app runs them the same way. [`World`] commands are the app's hooks
//! (the harness's `window.__demo`): each app's are a [`Grammar`] (usually
//! `#[derive(Grammar)]`, see [`crate::grammar`]) that runs them.
//!
//! Extensions the harness does not know (native drivers only):
//! - `size W H [scale]`: the optional third argument sets the device scale of
//!   the headless renderer (the harness always captures at 2x).
//! - Low-level input the live window's control channel needs to replay
//!   trackpad, keyboard and IME input: `dblclick`, `wheel` options (modifiers,
//!   trackpad phases, `lines`), `keydown` / `keyup`, `preedit` / `commit` (and
//!   `commit "<text>" <combo>`, an IME ending its composition on a key it
//!   passes on) and `window-focus`.
//! - Gestures, as the platform hosts deliver them (steps one 120 Hz frame
//!   apart):
//!   - `pinch X Y SCALE [steps N]` / `rotate X Y DEGREES [steps N]`: a phased
//!     trackpad pinch (rotation) anchored at `(X, Y)`: `Began`, `N` `Changed`
//!     steps (default [`GESTURE_STEPS`]) whose factors multiply to `SCALE`
//!     (whose degrees add up to `DEGREES`, positive clockwise), `Ended`.
//!   - `smart-magnify X Y`: a two-finger double tap.
//!   - `swipe left|right [X Y] [discrete]`: a two-finger trackpad scroll
//!     gesture (phased precise wheel `Began`, `Changed` steps, `Ended`) whose
//!     fingers travel [`SWIPE_TRAVEL`] of the viewport width that way (right
//!     scrolls by a negative `dx`), at `(X, Y)` or the current pointer — the
//!     document turns it into a navigation swipe when nothing scrolls;
//!     `discrete` (also `swipe up|down [X Y] discrete`) sends one three-finger
//!     `swipeWithEvent:` instead.
//!   - `swipe up|down [X Y] [to P] [hold]`, `swipe left|right [X Y] fingers [to
//!     P] [hold]`: three fingers moving together on the trackpad (`FingerSwipe`
//!     `Began`, `Changed` steps, `Ended`) over `(X, Y)` or the current pointer,
//!     traveling `P` (default 1) of `stencil_ui`'s `SWIPE_DISTANCE`, so the
//!     document's swipe reaches progress `P`; `hold` keeps the fingers down (no
//!     `Ended`) for a shot of the held gesture.
//!   - `force-click X Y | force-click SELECTOR`: move there, press, Force Touch
//!     pressure stage 1, stage 2 (pressure .5), stage 1, release.
//!   - `touch down|up ID X Y`, `touch move ID X Y [steps N]`, `touch cancel
//!     ID`: finger `ID` on a touch screen (the first finger down is the primary
//!     pointer); each move comes a frame after the last, so the document sees
//!     real velocities. A long press is `touch down 1 X Y`, `wait 600`, `touch
//!     up 1 X Y`.
//! - `click` / `dblclick` options: `right` (secondary button) or `middle`
//!   (auxiliary button: a primary-selection paste on Linux, emulated headless)
//!   and held modifiers (`ctrl`, `meta`, `alt`, `shift`) after the target.
//! - `motion-at <ms>`: stops the document timeline like `freeze-anims` and puts
//!   every running animation (CSS transitions and animations, WAAPI animations,
//!   a playing screen effect) `ms` into its own run
//!   ([`Document::seek_animations`](stencil_ui::Document::seek_animations)), so
//!   the next `shot` shows that frame of each motion under way. Stopped time
//!   fires no timers, so an app's end-of-motion timer never runs; put a
//!   `freeze-anims` before the trigger when waiting for something (a shell's
//!   prompt) in between would otherwise let the motion finish first.
//! - `record start NAME [fps N] [speed X]`, `record speed X`, `record stop`:
//!   films the target document into `NAME.mp4` beside the shots (headless only;
//!   `ffmpeg` encodes it): a frame every `X × 1000 / N` ms of app time
//!   (defaults: [`RECORD_FPS`], speed 1, real time; `speed 20` is a time-lapse,
//!   `speed 0.25` slow motion), the caret shown. Each frame shows its own
//!   moment: time advances to it, through `wait`s, typing, gestures and settles
//!   alike. `record speed X` changes the pace from the next frame on, `record
//!   stop` finishes the file (so does the scenario's end). Stretches a served
//!   session passes without frames (quiet time between commands) are left out.
//! - `appearance light|dark`: the system appearance every document follows
//!   ([`Doc::appearance`](crate::Doc::appearance)).
//! - `reduce-motion on|off`: the system Reduce Motion setting every document
//!   follows (animations and transitions jump to their end).
//! - `reduce-transparency on|off`, `increase-contrast on|off`,
//!   `differentiate-without-color on|off`: document accessibility preferences.
//!   These affect only the session, never global OS settings.
//! - `target <name>`: later input and inspection commands go to another of the
//!   app's documents (Reel's `popup`); `main` is the first.
//! - `menu <id>`: choose the enabled menu action `id` of the target document
//!   ([`Doc::menus`](crate::Doc::menus)): from its open context menu (which
//!   then closes), else its menu bar, Dock or tray menu. `menu-close` dismisses
//!   the open context menu.
//! - `devtools [open|close]`: opens the devtools window ([`stencil_devtools`])
//!   on the main document as the document `devtools` (so `target devtools`
//!   drives it and `shot` captures it), or closes it.
//! - `a11y ACTION SELECTOR [VALUE]`: an assistive-technology action (AccessKit
//!   [`Action`], [`A11Y_ACTIONS`]) on the first element matching `SELECTOR`
//!   (one token: quote selectors with spaces), as a screen reader requests it:
//!   `set-scroll-offset X,Y`, `set-value TEXT`, `replace-selected-text TEXT`
//!   and `set-text-selection ANCHOR,FOCUS` (character indices in the field's
//!   value) take a value, the others none.
//! - `drop TARGET [file PATH]... [text "T"] [url U]... [copy|move|link]
//!   [hold]`: a system drag from another app carrying those files, text and
//!   URLs enters the window at `TARGET` (`X Y`, or the center of the first
//!   element matching a one-token selector), moves over it and drops; the
//!   operation word limits the source to that operation (default: any). The
//!   drop operation the document chose is the result; a target that rejects the
//!   drag gets no `Drop` (the drag leaves) and the command fails. `hold` keeps
//!   the drag hovering there instead of dropping, so a shot shows the target's
//!   drag-over highlight; the next `drop` moves it on.
//! - `drag-end [copy|move|link|none]`: the system ends the target document's
//!   drag out of the window
//!   ([`Document::start_drag`](stencil_ui::Document::start_drag)) with that
//!   operation (default `none`: canceled); fails when none is in progress.
//! - System integration of the target document ([`System`](crate::System),
//!   [`Doc::system_event`](crate::Doc::system_event)):
//!   - `dialog [ID] open PATH...`, `dialog [ID] save PATH`, `dialog [ID]
//!     cancel`, `dialog [ID] button N [checked|unchecked]`: the user answers
//!     the oldest pending dialog headless or newest showing native dialog live
//!     (or dialog `ID`, the id its call returned); live answers are supported
//!     for macOS sheets and Windows COM pickers/task dialogs; fails when none
//!     is pending or the answer does not fit it (`open` on a message box, a
//!     button it lacks, several paths for a single pick). A `save` of
//!     `save_file` writes the file. Headless only: a live window's dialogs are
//!     native.
//!   - `haptic-reply [ID] submitted|unsupported`, `haptic-reply [ID] failed
//!     "MESSAGE"`: answers the oldest pending haptic request (or `ID`).
//!     Headless only, with no physical feedback. Submitted acknowledges a
//!     request, not hardware delivery.
//!   - `notification-click ID [ACTION]`: the user clicks the posted
//!     notification `ID` (or its action button); fails for unknown ones.
//!   - `global-shortcut ACCEL`: the user presses a registered global shortcut
//!     (`CmdOrCtrl+Shift+K`); fails when it is not registered.
//!   - `global-input key`, `global-input scroll DX DY`: the user types or
//!     scrolls (points, positive `DY` toward the end) anywhere on the system;
//!     every document with the global input monitor on gets it
//!     ([`System::set_input_monitor`](crate::System::set_input_monitor)); fails
//!     when none has it on.
//!   - `permission accessibility|input-monitoring on|off`: the user granted (or
//!     revoked) the privacy permission: every document's
//!     [`System::permission`](crate::System::permission) answers it from then
//!     on. Headless only: a live window reads the system's.
//!   - `open-files PATH...`, `open-url URL`, `second-instance [ARG...]`: the
//!     system asks the app to open files or a URL, or a second launch hands
//!     over its arguments (from this process's working directory; its
//!     `--open-url` / `--open-file` requests arrive as their own events).
//!   - `power suspend|resume|lock|unlock`: a power or session change.
//!   - `share-finish [SERVICE|cancel]`: the share UI
//!     ([`System::share`](crate::System::share)) closes having shared through
//!     `SERVICE` (default `cancel`: nothing shared); fails when none is shown.
//!     Headless only: a live window's share UI is native.
//! - `webview SELECTOR title "T" | url "U" | loading P | failed "MESSAGE" |
//!   history BACK FORWARD | focus on|off | new-window "U" | inspector-page "U"
//!   | inspector-unavailable "MESSAGE" | security-key | media-blocked "HINT"`:
//!   what the web view of the first element matching `SELECTOR` (one token:
//!   quote selectors with spaces) reports, as a page would
//!   ([`Ui::web_event`](stencil_ui::Ui::web_event)): its title, the address it
//!   shows, load progress `0..=1` (`1`: done), a failure, whether history goes
//!   back and forward (`true`/`false`), keyboard focus, a new window it asks
//!   for, where its Web Inspector is when it did not open in a window of its
//!   own (a page to show, or a message for the user), a security key (WebAuthn)
//!   request the engine could not serve, audio or video the engine cannot load
//!   (with what the user can do about it). Fails when no match has a web view
//!   ([`Document::embed_web`](stencil_ui::Document::embed_web)). Headless there
//!   are no pages, so this is how scripts show one.
//! - `clipboard [text "T"] [html "H"] [file PATH]... [flavor TYPE PATH]...`,
//!   `clipboard clear`: the clipboard (headless: the session's, live: the
//!   system's) holds exactly those flavors; a raw flavor `TYPE` (a UTI such as
//!   `com.apple.drawing`, a MIME type) holds the bytes of the file at `PATH`,
//!   read when the command runs. Paste it with the paste key (`key Meta+v`),
//!   which runs [`Doc::paste`](crate::Doc::paste) before a text field's paste.
//! - `spelling [WORD[=GUESS,…]…]`: the target document's text fields are
//!   spell-checked against a deterministic dictionary in which exactly the
//!   `WORD`s are misspelled (case-insensitively; `GUESS`es are the replacement
//!   suggestions its text-field menu offers); `spelling` alone marks nothing,
//!   `spelling off` turns spell checking off. Headless sessions start with the
//!   empty dictionary; a live window swaps its platform checker for the
//!   dictionary.

use std::{fmt, path::PathBuf};

use stencil_platform::{
	Accelerator, ClipboardData, DragData, DropOp, GlobalInput, HapticOutcome, HostError, Modifiers,
	Permission, PowerEvent, ScrollPhase, SwipeDirection, accesskit::Action,
};
use stencil_ui::{WebEvent, WebInspector};

use crate::grammar::{Grammar, Token, quoted, tokenize, word};

/// A point in viewport CSS px.
pub type Point = [f32; 2];

/// `Changed` events of a `pinch` or `rotate` without `steps`.
pub const GESTURE_STEPS: u32 = 8;

/// Fraction of the viewport width an interactive `swipe`'s fingers travel.
pub const SWIPE_TRAVEL: f64 = 0.6;

/// What the finger of a `touch` command does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TouchAction {
	/// `down ID X Y`: touches down at the point.
	Down(Point),
	/// `move ID X Y [steps N]`: moves to the point in `steps` interpolated
	/// moves, each a frame after the last.
	Move {
		/// Where it ends.
		to:    Point,
		/// Interpolated moves (≥ 1).
		steps: u32,
	},
	/// `up ID X Y`: lifts at the point.
	Up(Point),
	/// `cancel ID`: the system takes the touch away (no `up` follows).
	Cancel,
}

/// Where `click` presses.
#[derive(Clone, Debug, PartialEq)]
pub enum ClickTarget {
	/// A viewport point.
	At(Point),
	/// The center of the first element matching a CSS selector.
	Selector(String),
}

/// The button a `click` presses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClickButton {
	/// The primary button (the default).
	#[default]
	Left,
	/// The secondary button (`right`).
	Right,
	/// The auxiliary button (`middle`).
	Middle,
}

/// Native `click` options: button and held modifiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClickOpts {
	/// The button.
	pub button: ClickButton,
	/// Held modifiers.
	pub mods:   Modifiers,
}

/// Native `wheel` options: modifiers, trackpad phases and line deltas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WheelOpts {
	/// Held modifiers (`ctrl` + wheel is Chrome's pinch-zoom).
	pub mods:     Modifiers,
	/// Finger phase (`phase began|changed|ended|canceled|maybegin`).
	pub phase:    ScrollPhase,
	/// Momentum phase (`momentum began|changed|ended|canceled`).
	pub momentum: ScrollPhase,
	/// A classic mouse wheel (`lines`): not pixel-precise.
	pub lines:    bool,
}

/// The `a11y` command's actions by DSL name.
pub const A11Y_ACTIONS: [(&str, Action); 17] = [
	("click", Action::Click),
	("focus", Action::Focus),
	("blur", Action::Blur),
	("scroll-into-view", Action::ScrollIntoView),
	("scroll-up", Action::ScrollUp),
	("scroll-down", Action::ScrollDown),
	("scroll-left", Action::ScrollLeft),
	("scroll-right", Action::ScrollRight),
	("set-scroll-offset", Action::SetScrollOffset),
	("set-value", Action::SetValue),
	("replace-selected-text", Action::ReplaceSelectedText),
	("set-text-selection", Action::SetTextSelection),
	("show-context-menu", Action::ShowContextMenu),
	("expand", Action::Expand),
	("collapse", Action::Collapse),
	("increment", Action::Increment),
	("decrement", Action::Decrement),
];

/// The DSL name of an `a11y` action; `None` for actions it does not send.
pub fn a11y_name(action: Action) -> Option<&'static str> {
	A11Y_ACTIONS
		.iter()
		.find(|(_, a)| *a == action)
		.map(|(name, _)| *name)
}

/// The value an `a11y` action carries.
#[derive(Clone, Debug, PartialEq)]
pub enum A11yData {
	/// None.
	None,
	/// `set-scroll-offset X,Y`: the scroll offset in CSS px.
	Offset(f64, f64),
	/// `set-value` / `replace-selected-text`: the text.
	Text(String),
	/// `set-text-selection ANCHOR,FOCUS`: character indices in the field's
	/// value.
	Selection(usize, usize),
}

/// How the `dialog` command answers a dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DialogAnswer {
	/// `open PATH...`: an open dialog picks these.
	Open(Vec<PathBuf>),
	/// `save PATH`: a save dialog chooses this file.
	Save(PathBuf),
	/// `cancel`: the dialog is canceled (a message box's cancel button).
	Cancel,
	/// `button N [checked|unchecked]`: a message box's button `N` (from 0),
	/// with its checkbox set (`None`: left as it was).
	Button {
		/// The button's index.
		index:   usize,
		/// The checkbox state.
		checked: Option<bool>,
	},
}

/// A harness command: the same in every app.
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
	/// `size W H [scale]`: viewport in CSS px (and device scale).
	Size {
		/// Width in CSS px.
		w:     f32,
		/// Height in CSS px.
		h:     f32,
		/// Device px per CSS px; `None` keeps the current scale.
		scale: Option<f32>,
	},
	/// `wait <ms>`: let time pass (frames at 120 Hz).
	Wait(f64),
	/// `move x y`: pointer move.
	Move {
		/// Viewport x.
		x: f32,
		/// Viewport y.
		y: f32,
	},
	/// `down [x y]`: primary button press, after moving to `(x, y)` when
	/// given (Playwright `mouse.down`); with `move` and `up` it draws drags.
	Down(Option<Point>),
	/// `up [x y]`: primary button release, after moving to `(x, y)` when
	/// given (Playwright `mouse.up`).
	Up(Option<Point>),
	/// `click x y | click <selector>` (`dblclick`: two clicks, the second
	/// with click count 2), then [`ClickOpts`].
	Click {
		/// Where.
		target: ClickTarget,
		/// 1, or 2 for `dblclick`.
		clicks: u32,
		/// Button and modifiers.
		opts:   ClickOpts,
	},
	/// `hover <selector>`: pointer to an element's center. Its tooltip shows
	/// once the pointer rests there 500 ms (`hover .x` then `wait 700` shots
	/// it settled; `move` arms one too, presses, keys and wheels dismiss it).
	Hover(String),
	/// `wheel dx dy [ctrl|meta|alt|shift]… [phase P] [momentum P] [lines]` at
	/// the current pointer position.
	Wheel {
		/// Horizontal delta in CSS px.
		dx:   f32,
		/// Vertical delta in CSS px.
		dy:   f32,
		/// Modifiers, phases, line deltas.
		opts: WheelOpts,
	},
	/// `pinch X Y SCALE [steps N]`: a phased trackpad pinch anchored at
	/// `(X, Y)`: `Began`, `steps` `Changed` magnifications whose factors
	/// multiply to `scale`, `Ended`, one frame apart.
	Pinch {
		/// The anchor (the pointer moves there first).
		at:    Point,
		/// Total zoom factor (> 0; 2 zooms in 2x).
		scale: f32,
		/// `Changed` events (≥ 1; [`GESTURE_STEPS`] by default).
		steps: u32,
	},
	/// `rotate X Y DEGREES [steps N]`: a phased trackpad rotation about
	/// `(X, Y)` by `degrees` (positive clockwise), shaped like `pinch`.
	Rotate {
		/// The anchor (the pointer moves there first).
		at:      Point,
		/// Total rotation in degrees, positive clockwise.
		degrees: f32,
		/// `Changed` events (≥ 1; [`GESTURE_STEPS`] by default).
		steps:   u32,
	},
	/// `smart-magnify X Y`: a two-finger double tap at `(X, Y)`.
	SmartMagnify(Point),
	/// `swipe left|right [X Y] [discrete]`, `swipe up|down [X Y] discrete`:
	/// a navigation swipe whose fingers move `direction`, at `(X, Y)` or the
	/// current pointer. Interactive (default): a two-finger trackpad scroll
	/// gesture traveling [`SWIPE_TRAVEL`] of the viewport width, which the
	/// document may turn into a swipe; `discrete`: one `swipeWithEvent:`.
	Swipe {
		/// The way the fingers move.
		direction: SwipeDirection,
		/// Where; `None`: the current pointer.
		at:        Option<Point>,
		/// A discrete three-finger swipe instead of a scroll gesture.
		discrete:  bool,
	},
	/// `swipe up|down [X Y] [to P] [hold]`, `swipe left|right [X Y] fingers
	/// [to P] [hold]`: three fingers moving together on the trackpad
	/// `direction`, over `(X, Y)` or the current pointer, until the swipe's
	/// progress reaches `to`; `hold` leaves them down.
	FingerSwipe {
		/// The way the fingers move.
		direction: SwipeDirection,
		/// Where; `None`: the current pointer.
		at:        Option<Point>,
		/// Travel as swipe progress, `0 < to ≤ 1`.
		to:        f32,
		/// The fingers stay down.
		hold:      bool,
	},
	/// `force-click X Y | force-click <selector>`: move there, press, Force
	/// Touch pressure stage 1, stage 2, back to stage 1, release, one frame
	/// apart.
	ForceClick(ClickTarget),
	/// `touch down|move|up ID X Y`, `touch move ID X Y steps N`, `touch
	/// cancel ID`: a finger on a touch screen.
	Touch {
		/// The touch's pointer id (the first finger down is the primary one).
		id:     u32,
		/// What it does.
		action: TouchAction,
	},
	/// `key <combo>` (`Meta+k`, `Escape`, `[`).
	Key(String),
	/// `keydown <combo>`: key down only (`keydown Alt`: a modifier key
	/// alone, as `flagsChanged:` reports it).
	KeyDown(String),
	/// `keyup <combo>`: key up only (`keyup Alt` releases the modifier).
	KeyUp(String),
	/// `type "<text>"` into the focused element.
	Type(String),
	/// `preedit "<text>"`: IME composition text (empty ends it).
	Preedit(String),
	/// `commit "<text>" [<combo>]`: IME-committed text; with a key, the IME
	/// commits as that key goes down and passes the key on, as macOS Hangul
	/// input methods do with Enter, Tab, Escape and the arrows (`keyDown:`,
	/// `insertText:`, then the key binding's `doCommandBySelector:`).
	Commit {
		/// The committed text.
		text: String,
		/// The key the IME commits on and passes on.
		key:  Option<String>,
	},
	/// `window-focus on|off`: the window becomes / stops being key.
	WindowFocus(bool),
	/// `appearance light|dark`: the system appearance (`true`: dark).
	Appearance(bool),
	/// `reduce-motion on|off`: the system Reduce Motion setting.
	ReduceMotion(bool),
	/// `reduce-transparency on|off`: prefer opaque material fallbacks.
	ReduceTransparency(bool),
	/// `increase-contrast on|off`: prefer higher contrast.
	IncreaseContrast(bool),
	/// `differentiate-without-color on|off`: use non-color status cues.
	DifferentiateWithoutColor(bool),
	/// `freeze-anims`: stop the document timeline.
	FreezeAnims,
	/// `thaw`: resume the stopped document timeline.
	Thaw,
	/// `motion-at <ms>`: stop the document timeline and put every running
	/// animation `ms` into its run.
	MotionAt(f64),
	/// `shot <name>`: capture `<name>.png` + `<name>.layout.json`.
	Shot(String),
	/// `record start|speed|stop`: film the target document (headless).
	Record(Record),
	/// `target <name>`: send later commands to the named document.
	Target(String),
	/// `menu <id>`: choose an enabled menu action of the target document.
	Menu(String),
	/// `menu-close`: dismiss the target document's context menu.
	MenuClose,
	/// `devtools [open|close]`: open the devtools on the main document (the
	/// document `devtools`), or close them.
	Devtools(bool),
	/// `a11y ACTION SELECTOR [VALUE]`: an assistive-technology action on the
	/// first element matching a CSS selector.
	A11y {
		/// What (one of [`A11Y_ACTIONS`]).
		action:   Action,
		/// The target element.
		selector: String,
		/// The action's value.
		data:     A11yData,
	},
	/// `drop TARGET [file PATH]... [text "T"] [url U]... [copy|move|link]
	/// [hold]`: a system drag entering, moving over and dropping on `target`.
	Drop {
		/// Where.
		target: ClickTarget,
		/// What the drag carries.
		data:   DragData,
		/// The only operation the source allows; `None`: any.
		op:     Option<DropOp>,
		/// Stay over `target` without dropping.
		hold:   bool,
	},
	/// `drag-end [copy|move|link|none]`: the system ends the drag out of the
	/// window with the operation the target performed.
	DragEnd(Option<DropOp>),
	/// `webview SELECTOR
	/// title|url|failed|new-window|inspector-page|inspector-unavailable|media-blocked
	/// "TEXT" | loading P | history BACK FORWARD | focus on|off | security-key`:
	/// the web view of the first matching element reports `event`.
	WebView {
		/// The element (one of whose matches has a web view).
		selector: String,
		/// What its page reports.
		event:    WebEvent,
	},
	/// `dialog [ID] open PATH... | save PATH | cancel | button N
	/// [checked|unchecked]`: answers a pending dialog.
	Dialog {
		/// The dialog; `None`: the oldest pending one.
		id:     Option<u64>,
		/// The answer.
		answer: DialogAnswer,
	},
	/// `haptic-reply [ID] submitted|unsupported` or `haptic-reply [ID] failed
	/// "MESSAGE"`: supplies a deterministic headless haptic response.
	HapticReply {
		/// The request; `None`: the oldest pending one.
		id:     Option<u64>,
		/// Simulated acknowledgement or failure.
		result: Result<HapticOutcome, HostError>,
	},
	/// `notification-click ID [ACTION]`: clicks a posted notification.
	NotificationClick {
		/// The notification's id.
		id:     String,
		/// Its action button; `None`: the notification itself.
		action: Option<String>,
	},
	/// `global-shortcut ACCEL`: presses a registered global shortcut.
	GlobalShortcut(Accelerator),
	/// `global-input key|scroll DX DY`: the user types or scrolls anywhere.
	GlobalInput(GlobalInput),
	/// `permission NAME on|off`: the user grants or revokes a privacy
	/// permission.
	Permission {
		/// The permission.
		permission: Permission,
		/// Whether it is granted now.
		granted:    bool,
	},
	/// `open-files PATH...`: the system asks the app to open files.
	OpenFiles(Vec<PathBuf>),
	/// `open-url URL`: the system asks the app to open a URL.
	OpenUrl(String),
	/// `second-instance [ARG...]`: a second launch hands over its arguments.
	SecondInstance(Vec<String>),
	/// `power suspend|resume|lock|unlock`: a power or session change.
	Power(PowerEvent),
	/// `share-finish [SERVICE|cancel]`: the shown share UI closes, shared
	/// through the service (`None`: canceled).
	ShareFinish(Option<String>),
	/// `spelling [WORD[=GUESS,…]…]` / `spelling off`: spell checks against a
	/// deterministic dictionary in which exactly the listed words are
	/// misspelled (with their replacement guesses), or turns spell checking
	/// off (`None`).
	Spelling(Option<Vec<String>>),
	/// `clipboard [text "T"] [html "H"] [file PATH]... [flavor TYPE PATH]...`
	/// / `clipboard clear`: the clipboard holds exactly these flavors.
	Clipboard(ClipboardFill),
}

/// Frames per second of a `record start` without `fps`.
pub const RECORD_FPS: u32 = 60;

/// Most frames per second `record start` takes.
pub const RECORD_FPS_MAX: u32 = 240;

/// What the `record` command does.
#[derive(Clone, Debug, PartialEq)]
pub enum Record {
	/// `start NAME [fps N] [speed X]`: starts filming the target document
	/// into `NAME.mp4`.
	Start {
		/// The video's file stem.
		name:  String,
		/// Frames per second of video.
		fps:   u32,
		/// App time per video time: above 1 a time-lapse, below slow motion.
		speed: f64,
	},
	/// `speed X`: films at another pace from the next frame on.
	Speed(f64),
	/// `stop`: finishes the video.
	Stop,
}

/// What the `clipboard` command puts on the clipboard.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClipboardFill {
	/// Plain text.
	pub text:    Option<String>,
	/// HTML.
	pub html:    Option<String>,
	/// File paths.
	pub files:   Vec<PathBuf>,
	/// Raw flavors: each type with the file holding its bytes.
	pub flavors: Vec<(String, PathBuf)>,
}

impl ClipboardFill {
	/// The clipboard contents, reading each raw flavor's file.
	///
	/// # Errors
	/// A flavor's file cannot be read.
	pub fn data(&self) -> Result<ClipboardData, String> {
		let custom = self
			.flavors
			.iter()
			.map(|(kind, path)| {
				std::fs::read(path)
					.map(|bytes| (kind.clone(), bytes))
					.map_err(|e| format!("clipboard: cannot read {}: {e}", path.display()))
			})
			.collect::<Result<_, _>>()?;
		Ok(ClipboardData {
			text: self.text.clone(),
			html: self.html.clone(),
			image: None,
			files: self.files.clone(),
			custom,
		})
	}
}

impl Op {
	/// The command word.
	pub const fn name(&self) -> &'static str {
		match self {
			Self::Size { .. } => "size",
			Self::Wait(_) => "wait",
			Self::Move { .. } => "move",
			Self::Down(_) => "down",
			Self::Up(_) => "up",
			Self::Click { clicks: 2, .. } => "dblclick",
			Self::Click { .. } => "click",
			Self::Hover(_) => "hover",
			Self::Wheel { .. } => "wheel",
			Self::Pinch { .. } => "pinch",
			Self::Rotate { .. } => "rotate",
			Self::SmartMagnify(_) => "smart-magnify",
			Self::Swipe { .. } | Self::FingerSwipe { .. } => "swipe",
			Self::ForceClick(_) => "force-click",
			Self::Touch { .. } => "touch",
			Self::Key(_) => "key",
			Self::KeyDown(_) => "keydown",
			Self::KeyUp(_) => "keyup",
			Self::Type(_) => "type",
			Self::Preedit(_) => "preedit",
			Self::Commit { .. } => "commit",
			Self::WindowFocus(_) => "window-focus",
			Self::Appearance(_) => "appearance",
			Self::ReduceMotion(_) => "reduce-motion",
			Self::ReduceTransparency(_) => "reduce-transparency",
			Self::IncreaseContrast(_) => "increase-contrast",
			Self::DifferentiateWithoutColor(_) => "differentiate-without-color",
			Self::FreezeAnims => "freeze-anims",
			Self::Thaw => "thaw",
			Self::MotionAt(_) => "motion-at",
			Self::Shot(_) => "shot",
			Self::Record(_) => "record",
			Self::Target(_) => "target",
			Self::Menu(_) => "menu",
			Self::MenuClose => "menu-close",
			Self::Devtools(_) => "devtools",
			Self::A11y { .. } => "a11y",
			Self::Drop { .. } => "drop",
			Self::DragEnd(_) => "drag-end",
			Self::WebView { .. } => "webview",
			Self::Dialog { .. } => "dialog",
			Self::HapticReply { .. } => "haptic-reply",
			Self::NotificationClick { .. } => "notification-click",
			Self::GlobalShortcut(_) => "global-shortcut",
			Self::GlobalInput(_) => "global-input",
			Self::Permission { .. } => "permission",
			Self::OpenFiles(_) => "open-files",
			Self::OpenUrl(_) => "open-url",
			Self::SecondInstance(_) => "second-instance",
			Self::Power(_) => "power",
			Self::ShareFinish(_) => "share-finish",
			Self::Spelling(_) => "spelling",
			Self::Clipboard(_) => "clipboard",
		}
	}

	/// Whether it is user input (a context menu open in the target document
	/// is dismissed first, like a real modal menu).
	pub const fn is_input(&self) -> bool {
		matches!(
			self,
			Self::Move { .. }
				| Self::Down(_)
				| Self::Up(_)
				| Self::Click { .. }
				| Self::Hover(_)
				| Self::Wheel { .. }
				| Self::Pinch { .. }
				| Self::Rotate { .. }
				| Self::SmartMagnify(_)
				| Self::Swipe { .. }
				| Self::FingerSwipe { .. }
				| Self::ForceClick(_)
				| Self::Touch { .. }
				| Self::Key(_)
				| Self::KeyDown(_)
				| Self::KeyUp(_)
				| Self::Type(_)
				| Self::Preedit(_)
				| Self::Commit { .. }
				| Self::A11y { .. }
				| Self::Drop { .. }
				| Self::DragEnd(_)
		)
	}

	/// Parses a harness command; `Ok(None)` when `a`'s word is not one.
	fn parse(a: &Args<'_>) -> Result<Option<Self>, String> {
		Ok(Some(match a.head {
			"size" => {
				if a.len() != 2 && a.len() != 3 {
					return Err(format!("size: expected W H [scale], got {} argument(s)", a.len()));
				}
				let scale = if a.len() == 3 {
					Some(a.num32(2, "scale")?)
				} else {
					None
				};
				if scale.is_some_and(|s| s <= 0.0) {
					return Err("size: scale must be positive".to_owned());
				}
				Self::Size { w: a.num32(0, "W")?, h: a.num32(1, "H")?, scale }
			},
			"wait" => {
				a.arity(1)?;
				Self::Wait(a.num(0, "ms")?)
			},
			"move" => {
				a.arity(2)?;
				Self::Move { x: a.num32(0, "x")?, y: a.num32(1, "y")? }
			},
			"down" | "up" => {
				let at = match a.len() {
					0 => None,
					2 => Some(a.point(0)?),
					n => return Err(format!("{}: expected [x y], got {n} argument(s)", a.head)),
				};
				if a.head == "down" {
					Self::Down(at)
				} else {
					Self::Up(at)
				}
			},
			"click" | "dblclick" => {
				let (end, opts) = click_opts(a.args);
				let t = Args { head: a.head, args: &a.args[..end] };
				let target = if t.len() == 2 && t.is_num(0) && t.is_num(1) {
					ClickTarget::At(t.point(0)?)
				} else {
					ClickTarget::Selector(t.rest(0)?)
				};
				let clicks = if a.head == "click" { 1 } else { 2 };
				Self::Click { target, clicks, opts }
			},
			"hover" => Self::Hover(a.rest(0)?),
			"wheel" => {
				if a.len() < 2 {
					a.arity(2)?;
				}
				let opts = wheel_opts(&a.args[2..])?;
				Self::Wheel { dx: a.num32(0, "dx")?, dy: a.num32(1, "dy")?, opts }
			},
			"pinch" | "rotate" => {
				let usage = if a.head == "pinch" {
					"X Y SCALE [steps N]"
				} else {
					"X Y DEGREES [steps N]"
				};
				let steps = opt_steps(a, 3, GESTURE_STEPS, usage)?;
				let at = a.point(0)?;
				if a.head == "pinch" {
					let scale = a.num32(2, "SCALE")?;
					if scale <= 0.0 {
						return Err(format!("pinch: SCALE must be positive, got {scale}"));
					}
					Self::Pinch { at, scale, steps }
				} else {
					Self::Rotate { at, degrees: a.num32(2, "DEGREES")?, steps }
				}
			},
			"smart-magnify" => {
				a.arity(2)?;
				Self::SmartMagnify(a.point(0)?)
			},
			"swipe" => parse_swipe(a)?,
			"force-click" => Self::ForceClick(if a.len() == 2 && a.is_num(0) && a.is_num(1) {
				ClickTarget::At(a.point(0)?)
			} else {
				ClickTarget::Selector(a.rest(0)?)
			}),
			"touch" => parse_touch(a)?,
			"key" => Self::Key(a.text()?),
			"keydown" => Self::KeyDown(a.text()?),
			"keyup" => Self::KeyUp(a.text()?),
			"type" => Self::Type(a.text()?),
			"preedit" => Self::Preedit(a.text()?),
			"commit" => match a.args {
				[text] => Self::Commit { text: text.text.clone(), key: None },
				[text, key] => Self::Commit { text: text.text.clone(), key: Some(key.text.clone()) },
				_ => {
					return Err(format!(
						"commit: expected \"<text>\" [<combo>], got {} argument(s)",
						a.len()
					));
				},
			},
			"window-focus" => Self::WindowFocus(a.on_off()?),
			"appearance" => match a.text()?.as_str() {
				"light" => Self::Appearance(false),
				"dark" => Self::Appearance(true),
				v => return Err(format!("appearance: expected light|dark, got {v:?}")),
			},
			"reduce-motion" => Self::ReduceMotion(a.on_off()?),
			"reduce-transparency" => Self::ReduceTransparency(a.on_off()?),
			"increase-contrast" => Self::IncreaseContrast(a.on_off()?),
			"differentiate-without-color" => Self::DifferentiateWithoutColor(a.on_off()?),
			"freeze-anims" => {
				a.arity(0)?;
				Self::FreezeAnims
			},
			"thaw" => {
				a.arity(0)?;
				Self::Thaw
			},
			"motion-at" => {
				a.arity(1)?;
				let ms = a.num(0, "ms")?;
				if ms < 0.0 {
					return Err("motion-at: ms must not be negative".to_owned());
				}
				Self::MotionAt(ms)
			},
			"shot" => Self::Shot(file_stem("shot", a.text()?)?),
			"record" => Self::Record(parse_record(a)?),
			"target" => Self::Target(a.text()?),
			"menu" => Self::Menu(a.text()?),
			"menu-close" => {
				a.arity(0)?;
				Self::MenuClose
			},
			"devtools" => match a.len() {
				0 => Self::Devtools(true),
				1 => match a.args[0].text.as_str() {
					"open" => Self::Devtools(true),
					"close" => Self::Devtools(false),
					v => return Err(format!("devtools: expected open|close, got {v:?}")),
				},
				n => return Err(format!("devtools: expected at most 1 argument, got {n}")),
			},
			"a11y" => a11y(a)?,
			"drop" => parse_drop(a)?,
			"drag-end" => match a.len() {
				0 => Self::DragEnd(None),
				1 => match a.args[0].text.as_str() {
					"none" => Self::DragEnd(None),
					word => Self::DragEnd(Some(drop_op(word).ok_or_else(|| {
						format!("drag-end: expected copy|move|link|none, got {word:?}")
					})?)),
				},
				n => {
					return Err(format!(
						"drag-end: expected [copy|move|link|none], got {n} argument(s)"
					));
				},
			},
			"webview" => parse_webview(a)?,
			"dialog" => parse_dialog(a)?,
			"haptic-reply" => parse_haptic_reply(a)?,
			"notification-click" => match a.args {
				[id] => Self::NotificationClick { id: id.text.clone(), action: None },
				[id, action] => Self::NotificationClick {
					id:     id.text.clone(),
					action: Some(action.text.clone()),
				},
				_ => {
					return Err(format!(
						"notification-click: expected ID [ACTION], got {} argument(s)",
						a.len()
					));
				},
			},
			"global-shortcut" => {
				let text = a.text()?;
				let accelerator = text
					.parse()
					.map_err(|e| format!("global-shortcut: {e} in {text:?}"))?;
				Self::GlobalShortcut(accelerator)
			},
			"global-input" => Self::GlobalInput(match a.args {
				[kind] if kind.text == "key" => GlobalInput::KeyDown,
				[kind, ..] if kind.text == "scroll" && a.len() == 3 => {
					GlobalInput::Scroll { dx: a.num(1, "dx")?, dy: a.num(2, "dy")? }
				},
				_ => return Err("global-input: expected key | scroll DX DY".to_owned()),
			}),
			"permission" => match a.args {
				[name, state] => Self::Permission {
					permission: Permission::from_name(&name.text).ok_or_else(|| {
						format!(
							"permission: expected accessibility|input-monitoring, got {:?}",
							name.text
						)
					})?,
					granted:    match state.text.as_str() {
						"on" => true,
						"off" => false,
						other => return Err(format!("permission: expected on|off, got {other:?}")),
					},
				},
				_ => return Err("permission: expected NAME on|off".to_owned()),
			},
			"open-files" => {
				if a.is_empty() {
					return Err("open-files: expected PATH...".to_owned());
				}
				Self::OpenFiles(a.args.iter().map(|t| PathBuf::from(&t.text)).collect())
			},
			"open-url" => Self::OpenUrl(a.text()?),
			"second-instance" => Self::SecondInstance(a.args.iter().map(|t| t.text.clone()).collect()),
			"power" => {
				let word = a.text()?;
				Self::Power(
					POWER_EVENTS
						.iter()
						.find(|(name, _)| *name == word)
						.map(|(_, event)| *event)
						.ok_or_else(|| {
							format!("power: expected suspend|resume|lock|unlock, got {word:?}")
						})?,
				)
			},
			"share-finish" => match a.args {
				[] => Self::ShareFinish(None),
				[token] if token.text == "cancel" => Self::ShareFinish(None),
				[service] => Self::ShareFinish(Some(service.text.clone())),
				_ => {
					return Err(format!(
						"share-finish: expected [SERVICE|cancel], got {} argument(s)",
						a.len()
					));
				},
			},
			"spelling" => match a.args {
				[token] if token.text == "off" => Self::Spelling(None),
				words => Self::Spelling(Some(words.iter().map(|t| t.text.clone()).collect())),
			},
			"clipboard" => parse_clipboard(a)?,
			_ => return Ok(None),
		}))
	}
}

/// Canonical DSL spelling; parses back to the same command.
impl fmt::Display for Op {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(self.name())?;
		match self {
			Self::Size { w, h, scale } => {
				write!(f, " {w} {h}")?;
				if let Some(s) = scale {
					write!(f, " {s}")?;
				}
				Ok(())
			},
			Self::FreezeAnims | Self::Thaw | Self::MenuClose | Self::Devtools(true) => Ok(()),
			Self::Devtools(false) => f.write_str(" close"),
			Self::Wait(ms) | Self::MotionAt(ms) => write!(f, " {ms}"),
			Self::Record(Record::Start { name, fps, speed }) => {
				write!(f, " start {name}")?;
				if *fps != RECORD_FPS {
					write!(f, " fps {fps}")?;
				}
				if *speed != 1.0 {
					write!(f, " speed {speed}")?;
				}
				Ok(())
			},
			Self::Record(Record::Speed(speed)) => write!(f, " speed {speed}"),
			Self::Record(Record::Stop) => f.write_str(" stop"),
			Self::WindowFocus(on)
			| Self::ReduceMotion(on)
			| Self::ReduceTransparency(on)
			| Self::IncreaseContrast(on)
			| Self::DifferentiateWithoutColor(on) => {
				write!(f, " {}", if *on { "on" } else { "off" })
			},
			Self::Appearance(dark) => write!(f, " {}", if *dark { "dark" } else { "light" }),
			Self::Hover(query) => write!(f, " {query}"),
			Self::Move { x, y } => write!(f, " {x} {y}"),
			Self::Down(at) | Self::Up(at) => match at {
				Some([x, y]) => write!(f, " {x} {y}"),
				None => Ok(()),
			},
			Self::Click { target, opts, .. } => {
				match target {
					ClickTarget::At([x, y]) => write!(f, " {x} {y}")?,
					ClickTarget::Selector(selector) => write!(f, " {selector}")?,
				}
				match opts.button {
					ClickButton::Left => {},
					ClickButton::Right => f.write_str(" right")?,
					ClickButton::Middle => f.write_str(" middle")?,
				}
				mod_words(f, opts.mods)
			},
			Self::Wheel { dx, dy, opts } => {
				write!(f, " {dx} {dy}")?;
				mod_words(f, opts.mods)?;
				if opts.phase != ScrollPhase::None {
					write!(f, " phase {}", phase_name(opts.phase))?;
				}
				if opts.momentum != ScrollPhase::None {
					write!(f, " momentum {}", phase_name(opts.momentum))?;
				}
				if opts.lines {
					f.write_str(" lines")?;
				}
				Ok(())
			},
			Self::Pinch { at: [x, y], scale: value, steps }
			| Self::Rotate { at: [x, y], degrees: value, steps } => {
				write!(f, " {x} {y} {value}")?;
				if *steps != GESTURE_STEPS {
					write!(f, " steps {steps}")?;
				}
				Ok(())
			},
			Self::SmartMagnify([x, y]) => write!(f, " {x} {y}"),
			Self::Swipe { direction, at, discrete } => {
				write!(f, " {}", swipe_name(*direction))?;
				if let Some([x, y]) = at {
					write!(f, " {x} {y}")?;
				}
				if *discrete {
					f.write_str(" discrete")?;
				}
				Ok(())
			},
			Self::FingerSwipe { direction, at, to, hold } => {
				write!(f, " {}", swipe_name(*direction))?;
				if let Some([x, y]) = at {
					write!(f, " {x} {y}")?;
				}
				if matches!(direction, SwipeDirection::Left | SwipeDirection::Right) {
					f.write_str(" fingers")?;
				}
				if (*to - 1.0).abs() > f32::EPSILON {
					write!(f, " to {to}")?;
				}
				if *hold {
					f.write_str(" hold")?;
				}
				Ok(())
			},
			Self::ForceClick(target) => match target {
				ClickTarget::At([x, y]) => write!(f, " {x} {y}"),
				ClickTarget::Selector(selector) => write!(f, " {selector}"),
			},
			Self::Touch { id, action } => match action {
				TouchAction::Down([x, y]) => write!(f, " down {id} {x} {y}"),
				TouchAction::Move { to: [x, y], steps } => {
					write!(f, " move {id} {x} {y}")?;
					if *steps != 1 {
						write!(f, " steps {steps}")?;
					}
					Ok(())
				},
				TouchAction::Up([x, y]) => write!(f, " up {id} {x} {y}"),
				TouchAction::Cancel => write!(f, " cancel {id}"),
			},
			Self::Key(combo) | Self::KeyDown(combo) | Self::KeyUp(combo) => write!(f, " {combo}"),
			Self::Type(text) | Self::Preedit(text) | Self::Commit { text, key: None } => {
				f.write_str(" ")?;
				quoted(f, text)
			},
			Self::Commit { text, key: Some(key) } => {
				f.write_str(" ")?;
				quoted(f, text)?;
				write!(f, " {key}")
			},
			Self::Shot(name) | Self::Target(name) => write!(f, " {name}"),
			Self::Menu(id) => {
				f.write_str(" ")?;
				word(f, id)
			},
			Self::A11y { action, selector, data } => {
				write!(f, " {} ", a11y_name(*action).unwrap_or("?"))?;
				word(f, selector)?;
				match data {
					A11yData::None => Ok(()),
					A11yData::Offset(x, y) => write!(f, " {x},{y}"),
					A11yData::Text(text) => {
						f.write_str(" ")?;
						quoted(f, text)
					},
					A11yData::Selection(anchor, focus) => write!(f, " {anchor},{focus}"),
				}
			},
			Self::Drop { target, data, op, hold } => {
				match target {
					ClickTarget::At([x, y]) => write!(f, " {x} {y}")?,
					ClickTarget::Selector(selector) => {
						f.write_str(" ")?;
						word(f, selector)?;
					},
				}
				for path in &data.files {
					f.write_str(" file ")?;
					word(f, &path.to_string_lossy())?;
				}
				if let Some(text) = &data.text {
					f.write_str(" text ")?;
					quoted(f, text)?;
				}
				for url in &data.urls {
					f.write_str(" url ")?;
					word(f, url)?;
				}
				if let Some(op) = op {
					write!(f, " {}", drop_op_name(*op))?;
				}
				if *hold {
					f.write_str(" hold")?;
				}
				Ok(())
			},
			Self::DragEnd(op) => write!(f, " {}", op.map_or("none", drop_op_name)),
			Self::WebView { selector, event } => {
				f.write_str(" ")?;
				word(f, selector)?;
				let (kind, text) = match event {
					WebEvent::Title(text) => ("title", text),
					WebEvent::Url(text) => ("url", text),
					WebEvent::Failed(text) => ("failed", text),
					WebEvent::NewWindow(text) => ("new-window", text),
					WebEvent::MediaBlocked(text) => ("media-blocked", text),
					WebEvent::Inspector(WebInspector::Page(text)) => ("inspector-page", text),
					WebEvent::Inspector(WebInspector::Unavailable(text)) => {
						("inspector-unavailable", text)
					},
					WebEvent::Progress(p) => return write!(f, " loading {p}"),
					WebEvent::History { back, forward } => {
						return write!(f, " history {back} {forward}");
					},
					WebEvent::Focus(on) => {
						return write!(f, " focus {}", if *on { "on" } else { "off" });
					},
					WebEvent::SecurityKey => return f.write_str(" security-key"),
					// Stills come from native pages only; no scenario line plays one.
					WebEvent::Snapshot { size: [w, h], .. } => {
						return write!(f, " snapshot {w}x{h}");
					},
				};
				write!(f, " {kind} ")?;
				quoted(f, text)
			},
			Self::HapticReply { id, result } => {
				if let Some(id) = id {
					write!(f, " {id}")?;
				}
				match result {
					Ok(HapticOutcome::Submitted) => f.write_str(" submitted"),
					Err(HostError::Unsupported) => f.write_str(" unsupported"),
					Err(HostError::Failed(message) | HostError::Locked(message)) => {
						f.write_str(" failed ")?;
						quoted(f, message)
					},
				}
			},
			Self::Dialog { id, answer } => {
				if let Some(id) = id {
					write!(f, " {id}")?;
				}
				match answer {
					DialogAnswer::Open(paths) => {
						f.write_str(" open")?;
						for path in paths {
							f.write_str(" ")?;
							word(f, &path.to_string_lossy())?;
						}
						Ok(())
					},
					DialogAnswer::Save(path) => {
						f.write_str(" save ")?;
						word(f, &path.to_string_lossy())
					},
					DialogAnswer::Cancel => f.write_str(" cancel"),
					DialogAnswer::Button { index, checked } => {
						write!(f, " button {index}")?;
						match checked {
							Some(true) => f.write_str(" checked"),
							Some(false) => f.write_str(" unchecked"),
							None => Ok(()),
						}
					},
				}
			},
			Self::NotificationClick { id, action } => {
				f.write_str(" ")?;
				word(f, id)?;
				if let Some(action) = action {
					f.write_str(" ")?;
					word(f, action)?;
				}
				Ok(())
			},
			Self::GlobalShortcut(accelerator) => write!(f, " {accelerator}"),
			Self::GlobalInput(GlobalInput::KeyDown) => f.write_str(" key"),
			Self::GlobalInput(GlobalInput::Scroll { dx, dy }) => write!(f, " scroll {dx} {dy}"),
			Self::Permission { permission, granted } => {
				write!(f, " {} {}", permission.name(), if *granted { "on" } else { "off" })
			},
			Self::OpenFiles(paths) => {
				for path in paths {
					f.write_str(" ")?;
					word(f, &path.to_string_lossy())?;
				}
				Ok(())
			},
			Self::OpenUrl(url) => {
				f.write_str(" ")?;
				word(f, url)
			},
			Self::SecondInstance(args) => {
				for arg in args {
					f.write_str(" ")?;
					word(f, arg)?;
				}
				Ok(())
			},
			Self::Power(event) => {
				let name = POWER_EVENTS
					.iter()
					.find(|(_, e)| e == event)
					.map_or("?", |(name, _)| name);
				write!(f, " {name}")
			},
			Self::ShareFinish(Some(service)) => {
				f.write_str(" ")?;
				word(f, service)
			},
			Self::ShareFinish(None) => f.write_str(" cancel"),
			Self::Spelling(None) => f.write_str(" off"),
			Self::Spelling(Some(words)) => {
				for w in words {
					f.write_str(" ")?;
					word(f, w)?;
				}
				Ok(())
			},
			Self::Clipboard(fill) if *fill == ClipboardFill::default() => f.write_str(" clear"),
			Self::Clipboard(fill) => {
				if let Some(text) = &fill.text {
					f.write_str(" text ")?;
					quoted(f, text)?;
				}
				if let Some(html) = &fill.html {
					f.write_str(" html ")?;
					quoted(f, html)?;
				}
				for path in &fill.files {
					f.write_str(" file ")?;
					word(f, &path.to_string_lossy())?;
				}
				for (kind, path) in &fill.flavors {
					f.write_str(" flavor ")?;
					word(f, kind)?;
					f.write_str(" ")?;
					word(f, &path.to_string_lossy())?;
				}
				Ok(())
			},
		}
	}
}

/// `name` when it can name an output file (`[A-Za-z0-9_.-]+`); `head` is the
/// command the error names.
fn file_stem(head: &str, name: String) -> Result<String, String> {
	let valid = !name.is_empty()
		&& name
			.chars()
			.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
	if valid {
		Ok(name)
	} else {
		Err(format!("{head}: name must match [A-Za-z0-9_.-]+, got {name:?}"))
	}
}

/// Parses `record start NAME [fps N] [speed X]`, `record speed X` and
/// `record stop`.
fn parse_record(a: &Args<'_>) -> Result<Record, String> {
	const USAGE: &str = "record: expected start NAME [fps N] [speed X], speed X or stop";
	let speed = |i: usize| match a.num(i, "speed")? {
		x if x > 0.0 && x.is_finite() => Ok(x),
		x => Err(format!("record: speed must be positive, got {x}")),
	};
	let Some((word, rest)) = a.args.split_first() else {
		return Err(USAGE.to_owned());
	};
	Ok(match (word.text.as_str(), rest) {
		("stop", []) => Record::Stop,
		("speed", [_]) => Record::Speed(speed(1)?),
		("start", [name, options @ ..]) => {
			let name = file_stem("record", name.text.clone())?;
			let (mut fps, mut pace) = (RECORD_FPS, 1.0);
			for (i, option) in options.iter().enumerate().step_by(2) {
				let at = i + 3;
				match option.text.as_str() {
					"fps" => {
						let n = a.num(at, "fps")?;
						if !(1.0..=f64::from(RECORD_FPS_MAX)).contains(&n) || n.fract() != 0.0 {
							return Err(format!(
								"record: fps must be a whole number from 1 to {RECORD_FPS_MAX}, got {n}"
							));
						}
						fps = n as u32;
					},
					"speed" => pace = speed(at)?,
					other => return Err(format!("record: unknown option {other:?}; {USAGE}")),
				}
			}
			Record::Start { name, fps, speed: pace }
		},
		_ => return Err(USAGE.to_owned()),
	})
}

/// Parses `clipboard [text "T"] [html "H"] [file PATH]... [flavor TYPE
/// PATH]...` and `clipboard clear`.
fn parse_clipboard(a: &Args<'_>) -> Result<Op, String> {
	const USAGE: &str =
		"clipboard: expected clear or [text \"T\"] [html \"H\"] [file PATH]... [flavor TYPE PATH]...";
	if let [token] = a.args
		&& token.text == "clear"
		&& !token.quoted
	{
		return Ok(Op::Clipboard(ClipboardFill::default()));
	}
	if a.is_empty() {
		return Err(USAGE.to_owned());
	}
	let mut fill = ClipboardFill::default();
	let mut it = a.args.iter();
	while let Some(t) = it.next() {
		let word = t.text.as_str();
		let mut value = || {
			it.next()
				.map(|v| v.text.clone())
				.ok_or_else(|| format!("clipboard: {word} needs a value"))
		};
		match word {
			"text" if fill.text.is_some() => return Err("clipboard: more than one text".to_owned()),
			"text" => fill.text = Some(value()?),
			"html" if fill.html.is_some() => return Err("clipboard: more than one html".to_owned()),
			"html" => fill.html = Some(value()?),
			"file" => fill.files.push(value()?.into()),
			"flavor" => {
				let kind = value()?;
				let path = it
					.next()
					.ok_or_else(|| format!("clipboard: flavor {kind} needs a PATH"))?;
				fill.flavors.push((kind, path.text.clone().into()));
			},
			_ => return Err(format!("clipboard: unknown option {word:?}; {USAGE}")),
		}
	}
	Ok(Op::Clipboard(fill))
}

/// The `swipe` command's directions by DSL name.
const SWIPE_DIRECTIONS: [(&str, SwipeDirection); 4] = [
	("left", SwipeDirection::Left),
	("right", SwipeDirection::Right),
	("up", SwipeDirection::Up),
	("down", SwipeDirection::Down),
];

/// The DSL name of a swipe direction.
fn swipe_name(direction: SwipeDirection) -> &'static str {
	SWIPE_DIRECTIONS
		.iter()
		.find(|(_, d)| *d == direction)
		.map_or("?", |(name, _)| name)
}

/// Parses the optional `steps N` after `a`'s first `fixed` arguments:
/// `default` when absent; `usage` (the arguments' grammar) names the
/// command's shape in errors.
fn opt_steps(a: &Args<'_>, fixed: usize, default: u32, usage: &str) -> Result<u32, String> {
	match a.args.get(fixed..) {
		Some([]) => Ok(default),
		Some([word, _]) if word.text == "steps" && !word.quoted => {
			let n = a.num(fixed + 1, "steps")?;
			if n >= 1.0 && n.fract() == 0.0 && n <= f64::from(u32::MAX) {
				Ok(n as u32)
			} else {
				Err(format!("{}: steps must be a whole number ≥ 1, got {n}", a.head))
			}
		},
		_ => Err(format!("{}: expected {usage}", a.head)),
	}
}

/// Parses `swipe left|right [X Y] [discrete]` / `swipe up|down [X Y]
/// [to P] [hold]` / `swipe left|right [X Y] fingers [to P] [hold]` /
/// `swipe up|down [X Y] discrete`.
fn parse_swipe(a: &Args<'_>) -> Result<Op, String> {
	const USAGE: &str = "swipe: expected left|right [X Y] [discrete], left|right [X Y] fingers [to \
	                     P] [hold] or up|down [X Y] [to P] [hold|discrete]";
	let Some((word, rest)) = a.args.split_first() else {
		return Err(USAGE.to_owned());
	};
	let direction = SWIPE_DIRECTIONS
		.iter()
		.find(|(name, _)| *name == word.text)
		.map(|(_, d)| *d)
		.ok_or_else(|| format!("swipe: expected left|right|up|down, got {:?}", word.text))?;
	let (rest, discrete) = match rest {
		[head @ .., last] if last.text == "discrete" && !last.quoted => (head, true),
		_ => (rest, false),
	};
	let (rest, hold) = match rest {
		[head @ .., last] if last.text == "hold" && !last.quoted => (head, true),
		_ => (rest, false),
	};
	let (rest, to) = match rest {
		[head @ .., word, n] if word.text == "to" && !word.quoted => {
			let to = Args { head: a.head, args: &rest[rest.len() - 2..] }.num(1, "to")?;
			if !(to > 0.0 && to <= 1.0) {
				return Err(format!("swipe: to must be in (0, 1], got {}", n.text));
			}
			(head, Some(to))
		},
		_ => (rest, None),
	};
	let (rest, fingers) = match rest {
		[head @ .., last] if last.text == "fingers" && !last.quoted => (head, true),
		_ => (rest, false),
	};
	let at = match rest {
		[] => None,
		[_, _] => Some(Args { head: a.head, args: rest }.point(0)?),
		_ => return Err(USAGE.to_owned()),
	};
	let vertical = matches!(direction, SwipeDirection::Up | SwipeDirection::Down);
	if fingers && discrete {
		return Err(USAGE.to_owned());
	}
	if (vertical || fingers) && !discrete {
		#[expect(clippy::cast_possible_truncation, reason = "a progress in (0, 1]")]
		let to = to.unwrap_or(1.0) as f32;
		return Ok(Op::FingerSwipe { direction, at, to, hold });
	}
	if to.is_some() || hold {
		return Err(USAGE.to_owned());
	}
	Ok(Op::Swipe { direction, at, discrete })
}

/// Parses `touch down|move|up ID X Y [steps N]` / `touch cancel ID`.
fn parse_touch(a: &Args<'_>) -> Result<Op, String> {
	const USAGE: &str = "touch: expected down|up ID X Y, move ID X Y [steps N] or cancel ID";
	let Some((verb, rest)) = a.args.split_first() else {
		return Err(USAGE.to_owned());
	};
	let b = Args { head: a.head, args: rest };
	let action = match verb.text.as_str() {
		"cancel" if b.len() == 1 => TouchAction::Cancel,
		"cancel" => return Err("touch: expected cancel ID".to_owned()),
		"down" | "up" if b.len() == 3 => {
			let at = b.point(1)?;
			if verb.text == "down" {
				TouchAction::Down(at)
			} else {
				TouchAction::Up(at)
			}
		},
		"down" | "up" => return Err(format!("touch: expected {} ID X Y", verb.text)),
		"move" => {
			let steps = opt_steps(&b, 3, 1, "move ID X Y [steps N]")?;
			TouchAction::Move { to: b.point(1)?, steps }
		},
		_ => return Err(USAGE.to_owned()),
	};
	let id = b.num(0, "ID")?;
	if id < 0.0 || id.fract() != 0.0 || id > f64::from(u32::MAX) {
		return Err(format!("touch: bad touch id {id}"));
	}
	Ok(Op::Touch { id: id as u32, action })
}

/// Parses a haptic response using the same optional leading id as dialogs.
fn parse_haptic_reply(a: &Args<'_>) -> Result<Op, String> {
	const USAGE: &str =
		"haptic-reply: expected [ID] submitted|unsupported or [ID] failed \"MESSAGE\"";
	let mut args = a.args;
	let id = args
		.first()
		.and_then(|token| token.text.parse::<u64>().ok());
	if id.is_some() {
		args = &args[1..];
	}
	let result = match args {
		[status] if status.text == "submitted" => Ok(HapticOutcome::Submitted),
		[status] if status.text == "unsupported" => Err(HostError::Unsupported),
		[status, message] if status.text == "failed" => Err(HostError::Failed(message.text.clone())),
		_ => return Err(USAGE.to_owned()),
	};
	Ok(Op::HapticReply { id, result })
}

/// The `power` command's events by DSL name.
const POWER_EVENTS: [(&str, PowerEvent); 4] = [
	("suspend", PowerEvent::Suspend),
	("resume", PowerEvent::Resume),
	("lock", PowerEvent::Lock),
	("unlock", PowerEvent::Unlock),
];

/// Parses `dialog [ID] open PATH... | save PATH | cancel | button N
/// [checked|unchecked]`.
fn parse_dialog(a: &Args<'_>) -> Result<Op, String> {
	const USAGE: &str =
		"dialog: expected [ID] open PATH... | save PATH | cancel | button N [checked|unchecked]";
	let (id, rest) = if a.is_num(0) {
		let n = &a.args[0].text;
		let id = n
			.parse()
			.map_err(|_| format!("dialog: bad dialog id {n:?}"))?;
		(Some(id), &a.args[1..])
	} else {
		(None, a.args)
	};
	let Some((verb, rest)) = rest.split_first() else {
		return Err(USAGE.to_owned());
	};
	let answer = match (verb.text.as_str(), rest) {
		("open", []) => {
			return Err("dialog open: expected PATH... (`dialog cancel` picks none)".to_owned());
		},
		("open", paths) => DialogAnswer::Open(paths.iter().map(|t| PathBuf::from(&t.text)).collect()),
		("save", [path]) => DialogAnswer::Save(PathBuf::from(&path.text)),
		("save", _) => return Err("dialog save: expected one PATH".to_owned()),
		("cancel", []) => DialogAnswer::Cancel,
		("cancel", _) => return Err("dialog cancel: takes no arguments".to_owned()),
		("button", [n, state @ ..]) => {
			let index = n
				.text
				.parse()
				.ok()
				.filter(|_| !n.quoted)
				.ok_or_else(|| format!("dialog button: bad button index {:?}", n.text))?;
			let checked = match state {
				[] => None,
				[s] if s.text == "checked" => Some(true),
				[s] if s.text == "unchecked" => Some(false),
				_ => return Err("dialog button: expected N [checked|unchecked]".to_owned()),
			};
			DialogAnswer::Button { index, checked }
		},
		("button", []) => return Err("dialog button: expected N [checked|unchecked]".to_owned()),
		_ => return Err(USAGE.to_owned()),
	};
	Ok(Op::Dialog { id, answer })
}

/// The DSL name of a drop operation.
pub const fn drop_op_name(op: DropOp) -> &'static str {
	match op {
		DropOp::Copy => "copy",
		DropOp::Move => "move",
		DropOp::Link => "link",
	}
}

/// The drop operation named `word`.
fn drop_op(word: &str) -> Option<DropOp> {
	[DropOp::Copy, DropOp::Move, DropOp::Link]
		.into_iter()
		.find(|&op| drop_op_name(op) == word)
}

/// Parses `drop TARGET [file PATH]... [text "T"] [url U]... [copy|move|link]
/// [hold]`.
fn parse_drop(a: &Args<'_>) -> Result<Op, String> {
	let (target, rest) = if a.len() >= 2 && a.is_num(0) && a.is_num(1) {
		(ClickTarget::At(a.point(0)?), &a.args[2..])
	} else {
		match a.args {
			[selector, rest @ ..] => (ClickTarget::Selector(selector.text.clone()), rest),
			[] => {
				return Err(
					"drop: expected TARGET [file PATH]... [text \"T\"] [url U]... [copy|move|link] \
					 [hold]"
						.to_owned(),
				);
			},
		}
	};
	let (mut data, mut op, mut hold) = (DragData::default(), None, false);
	let mut it = rest.iter();
	while let Some(t) = it.next() {
		let word = t.text.as_str();
		if word == "hold" && !t.quoted {
			hold = true;
			continue;
		}
		if let Some(o) = drop_op(word).filter(|_| !t.quoted) {
			if op.replace(o).is_some() {
				return Err("drop: more than one operation".to_owned());
			}
			continue;
		}
		let mut value = || {
			it.next()
				.map(|v| v.text.clone())
				.ok_or_else(|| format!("drop: {word} needs a value"))
		};
		match word {
			"file" => data.files.push(value()?.into()),
			"text" if data.text.is_some() => return Err("drop: more than one text".to_owned()),
			"text" => data.text = Some(value()?),
			"url" => data.urls.push(value()?),
			_ => return Err(format!("drop: unknown option {word:?}")),
		}
	}
	if data == DragData::default() {
		return Err("drop: the drag carries nothing (file, text or url)".to_owned());
	}
	Ok(Op::Drop { target, data, op, hold })
}

/// Parses `webview SELECTOR
/// title|url|failed|new-window|inspector-page|inspector-unavailable|media-blocked
/// "TEXT"`, `webview SELECTOR loading P`, `webview SELECTOR history BACK
/// FORWARD`, `webview SELECTOR focus on|off` and `webview SELECTOR
/// security-key`.
fn parse_webview(a: &Args<'_>) -> Result<Op, String> {
	const USAGE: &str = "webview: expected SELECTOR \
	                     title|url|failed|new-window|inspector-page|inspector-unavailable|\
	                     media-blocked \"TEXT\", loading P, history BACK FORWARD, focus on|off \
	                     or security-key";
	let [selector, kind, value @ ..] = a.args else {
		return Err(USAGE.to_owned());
	};
	let text = || match value {
		[text] => Ok(text.text.clone()),
		_ => Err(format!("webview {}: expected one \"TEXT\"", kind.text)),
	};
	let flag = |t: &Token, yes: &str, no: &str| match t.text.as_str() {
		w if w == yes => Ok(true),
		w if w == no => Ok(false),
		w => Err(format!("webview {}: expected {yes}|{no}, got {w:?}", kind.text)),
	};
	let event = match kind.text.as_str() {
		"title" => WebEvent::Title(text()?),
		"url" => WebEvent::Url(text()?),
		"failed" => WebEvent::Failed(text()?),
		"new-window" => WebEvent::NewWindow(text()?),
		"inspector-page" => WebEvent::Inspector(WebInspector::Page(text()?)),
		"inspector-unavailable" => WebEvent::Inspector(WebInspector::Unavailable(text()?)),
		"media-blocked" => WebEvent::MediaBlocked(text()?),
		"loading" => {
			let args = Args { head: "webview loading", args: value };
			args.arity(1)?;
			let p = args.num(0, "P")?;
			if !(0.0..=1.0).contains(&p) {
				return Err(format!("webview loading: P must be in [0, 1], got {p}"));
			}
			WebEvent::Progress(p)
		},
		"history" => match value {
			[back, forward] => WebEvent::History {
				back:    flag(back, "true", "false")?,
				forward: flag(forward, "true", "false")?,
			},
			_ => return Err("webview history: expected BACK FORWARD (true|false)".to_owned()),
		},
		"focus" => match value {
			[on] => WebEvent::Focus(flag(on, "on", "off")?),
			_ => return Err("webview focus: expected on|off".to_owned()),
		},
		"security-key" => {
			Args { head: "webview security-key", args: value }.arity(0)?;
			WebEvent::SecurityKey
		},
		_ => return Err(USAGE.to_owned()),
	};
	Ok(Op::WebView { selector: selector.text.clone(), event })
}

/// Parses `a11y ACTION SELECTOR [VALUE]`.
fn a11y(a: &Args<'_>) -> Result<Op, String> {
	let [name, selector, value @ ..] = a.args else {
		return Err("a11y: expected ACTION SELECTOR [VALUE]".to_owned());
	};
	let (_, action) = A11Y_ACTIONS
		.iter()
		.find(|(n, _)| *n == name.text)
		.ok_or_else(|| format!("a11y: unknown action {:?}", name.text))?;
	let name = name.text.as_str();
	let data = match action {
		Action::SetScrollOffset => {
			let (x, y) = a11y_pair(name, "X,Y", value)?;
			A11yData::Offset(x, y)
		},
		Action::SetTextSelection => {
			let (anchor, focus) = a11y_pair(name, "ANCHOR,FOCUS", value)?;
			A11yData::Selection(anchor, focus)
		},
		Action::SetValue | Action::ReplaceSelectedText => match value {
			[] => return Err(format!("a11y {name}: missing value")),
			// One token verbatim: a quoted "" clears.
			[text] => A11yData::Text(text.text.clone()),
			_ => A11yData::Text(a.rest(2)?),
		},
		_ if value.is_empty() => A11yData::None,
		_ => return Err(format!("a11y {name}: takes no value")),
	};
	Ok(Op::A11y { action: *action, selector: selector.text.clone(), data })
}

/// Parses the `X,Y` (or `X Y`) value of `a11y` action `name`.
fn a11y_pair<T: std::str::FromStr>(
	name: &str,
	what: &str,
	value: &[Token],
) -> Result<(T, T), String> {
	let joined = value
		.iter()
		.map(|t| t.text.as_str())
		.collect::<Vec<_>>()
		.join(" ");
	let parts: Vec<&str> = joined
		.split(|c: char| c == ',' || c.is_whitespace())
		.filter(|p| !p.is_empty())
		.collect();
	let num = |s: &str| {
		s.parse()
			.map_err(|_| format!("a11y {name}: bad number {s:?}"))
	};
	match parts[..] {
		[x, y] => Ok((num(x)?, num(y)?)),
		_ => Err(format!("a11y {name}: expected {what}, got {joined:?}")),
	}
}

/// An app's own scenario commands (the harness's `window.__demo` hooks): a
/// [`Grammar`] reads them (after the harness's [`Op`]s, so a world command
/// never shadows one) and `help dev` lists its forms.
pub trait World: Grammar {
	/// The app they drive.
	type App;

	/// Runs the command on `app`; the settle is how long the next command
	/// waits.
	///
	/// # Errors
	/// The command is unsupported, failed, or ends what the scenario can do.
	fn run(&self, app: &mut Self::App) -> Result<crate::Settle<Self::App>, crate::CommandError>;
}

/// One scenario command: the harness's or the app's.
#[derive(Clone, Debug, PartialEq)]
pub enum Command<W> {
	/// A harness command.
	Op(Op),
	/// An app command.
	World(W),
}

impl<W: fmt::Display> fmt::Display for Command<W> {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Op(op) => op.fmt(f),
			Self::World(world) => world.fmt(f),
		}
	}
}

/// Writes held modifiers as option words (` ctrl meta alt shift`).
fn mod_words(f: &mut fmt::Formatter<'_>, m: Modifiers) -> fmt::Result {
	for (on, name) in [(m.ctrl, "ctrl"), (m.cmd, "meta"), (m.alt, "alt"), (m.shift, "shift")] {
		if on {
			write!(f, " {name}")?;
		}
	}
	Ok(())
}

/// Folds a modifier word into `mods`; false when `word` is not one.
fn modifier(word: &str, mods: &mut Modifiers) -> bool {
	match word {
		"ctrl" | "control" => mods.ctrl = true,
		"meta" | "cmd" => mods.cmd = true,
		"alt" | "option" => mods.alt = true,
		"shift" => mods.shift = true,
		_ => return false,
	}
	true
}

/// Splits `click`'s trailing option words off its target: the target's
/// token count and the options.
fn click_opts(args: &[Token]) -> (usize, ClickOpts) {
	let mut opts = ClickOpts::default();
	let mut end = args.len();
	while end > 1 && !args[end - 1].quoted {
		let word = args[end - 1].text.as_str();
		if word == "right" {
			opts.button = ClickButton::Right;
		} else if word == "middle" {
			opts.button = ClickButton::Middle;
		} else if !modifier(word, &mut opts.mods) {
			break;
		}
		end -= 1;
	}
	(end, opts)
}

/// The DSL name of a scroll phase.
const fn phase_name(p: ScrollPhase) -> &'static str {
	match p {
		ScrollPhase::None => "none",
		ScrollPhase::Began => "began",
		ScrollPhase::Changed => "changed",
		ScrollPhase::Ended => "ended",
		ScrollPhase::Canceled => "canceled",
		ScrollPhase::MayBegin => "maybegin",
	}
}

/// Parses `wheel`'s options after `dx dy`.
fn wheel_opts(args: &[Token]) -> Result<WheelOpts, String> {
	let mut opts = WheelOpts::default();
	let mut it = args.iter();
	while let Some(t) = it.next() {
		if modifier(&t.text, &mut opts.mods) {
			continue;
		}
		match t.text.as_str() {
			"lines" => opts.lines = true,
			which @ ("phase" | "momentum") => {
				let name = it.next().map_or("", |t| t.text.as_str());
				let phase = match name {
					"none" => ScrollPhase::None,
					"began" => ScrollPhase::Began,
					"changed" => ScrollPhase::Changed,
					"ended" => ScrollPhase::Ended,
					"canceled" => ScrollPhase::Canceled,
					"maybegin" => ScrollPhase::MayBegin,
					v => return Err(format!("wheel: bad {which} {v:?}")),
				};
				if which == "phase" {
					opts.phase = phase;
				} else {
					opts.momentum = phase;
				}
			},
			v => return Err(format!("wheel: unknown option {v:?}")),
		}
	}
	Ok(opts)
}

/// A command plus the source line it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Step<W> {
	/// 1-based source line.
	pub line: usize,
	/// The trimmed source text.
	pub src:  String,
	/// The parsed command.
	pub cmd:  Command<W>,
}

/// Parse failure with file/line context.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{file}:{line}: {message}")]
pub struct ScenarioError {
	/// Source name.
	pub file:    String,
	/// 1-based line.
	pub line:    usize,
	/// What is wrong.
	pub message: String,
}

/// `^-?(\d+\.?\d*|\.\d+)$` on an unquoted token.
fn is_num(token: Option<&Token>) -> bool {
	let Some(token) = token.filter(|t| !t.quoted) else {
		return false;
	};
	let s = token.text.strip_prefix('-').unwrap_or(&token.text);
	let (int, frac) = match s.split_once('.') {
		Some((int, frac)) => (int, Some(frac)),
		None => (s, None),
	};
	let digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
	match frac {
		None => !int.is_empty() && digits(int),
		Some(frac) => digits(int) && digits(frac) && (!int.is_empty() || !frac.is_empty()),
	}
}

/// One command's word and arguments, with accessors producing the harness's
/// error messages.
pub struct Args<'a> {
	/// The command word.
	pub head: &'a str,
	/// Tokens after the command word.
	pub args: &'a [Token],
}

impl<'a> Args<'a> {
	/// A line's first word and the tokens after it; `None` for an empty
	/// line.
	pub fn new(tokens: &'a [Token]) -> Option<Self> {
		let (head, args) = tokens.split_first()?;
		Some(Self { head: &head.text, args })
	}

	/// Argument count.
	pub const fn len(&self) -> usize {
		self.args.len()
	}

	/// Whether there are no arguments.
	pub const fn is_empty(&self) -> bool {
		self.args.is_empty()
	}

	/// Whether argument `i` is an unquoted number.
	pub fn is_num(&self, i: usize) -> bool {
		is_num(self.args.get(i))
	}

	/// Argument `i` as a number.
	pub fn num(&self, i: usize, what: &str) -> Result<f64, String> {
		match self.args.get(i) {
			Some(a) if is_num(Some(a)) => a
				.text
				.parse()
				.map_err(|_| format!("{}: bad number {:?}", self.head, a.text)),
			arg => {
				let got = arg.map_or_else(|| "nothing".to_owned(), |a| format!("{:?}", a.text));
				Err(format!("{}: expected number for {what}, got {got}", self.head))
			},
		}
	}

	/// Argument `i` as an `f32`.
	pub fn num32(&self, i: usize, what: &str) -> Result<f32, String> {
		self.num(i, what).map(|v| v as f32)
	}

	/// Requires exactly `n` arguments.
	pub fn arity(&self, n: usize) -> Result<(), String> {
		if self.args.len() == n {
			Ok(())
		} else {
			Err(format!("{}: expected {n} argument(s), got {}", self.head, self.args.len()))
		}
	}

	/// A single `on|off` argument.
	pub fn on_off(&self) -> Result<bool, String> {
		self.arity(1)?;
		match self.args[0].text.as_str() {
			"on" => Ok(true),
			"off" => Ok(false),
			v => Err(format!("{}: expected on|off, got {v:?}", self.head)),
		}
	}

	/// Arguments from `from` on, joined by spaces (non-empty).
	pub fn rest(&self, from: usize) -> Result<String, String> {
		let s = self
			.args
			.get(from..)
			.unwrap_or_default()
			.iter()
			.map(|a| a.text.as_str())
			.collect::<Vec<_>>()
			.join(" ");
		let s = s.trim();
		if s.is_empty() {
			return Err(format!("{}: missing argument", self.head));
		}
		Ok(s.to_owned())
	}

	/// A single argument's text.
	pub fn text(&self) -> Result<String, String> {
		self.arity(1)?;
		Ok(self.args[0].text.clone())
	}

	/// Two numeric arguments starting at `i` as a point.
	pub fn point(&self, i: usize) -> Result<Point, String> {
		Ok([self.num32(i, "x")?, self.num32(i + 1, "y")?])
	}
}

/// Parses one line; `Ok(None)` for blank and comment-only lines.
pub fn parse_line<W: World>(raw: &str) -> Result<Option<Command<W>>, String> {
	let tokens = tokenize(raw)?;
	let Some(a) = Args::new(&tokens) else {
		return Ok(None);
	};
	if let Some(op) = Op::parse(&a)? {
		return Ok(Some(Command::Op(op)));
	}
	match W::from_tokens(&tokens) {
		Some(world) => world.map(|w| Some(Command::World(w))),
		None => Err(format!("unknown command {:?}", a.head)),
	}
}

/// Parses one line as a harness command: `Ok(None)` for blank lines and
/// words that are not harness commands (control or app commands).
pub fn parse_op(raw: &str) -> Result<Option<Op>, String> {
	let tokens = tokenize(raw)?;
	Args::new(&tokens).map_or(Ok(None), |a| Op::parse(&a))
}

/// Whether `raw` has no command (blank or comment-only; false when it does
/// not tokenize).
pub fn is_blank(raw: &str) -> bool {
	tokenize(raw).is_ok_and(|tokens| tokens.is_empty())
}

/// Parses scenario source into steps; fails on the first bad line.
pub fn parse<W: World>(source: &str, file: &str) -> Result<Vec<Step<W>>, ScenarioError> {
	let mut steps = Vec::new();
	for (idx, raw) in source.split('\n').enumerate() {
		let raw = raw.strip_suffix('\r').unwrap_or(raw);
		let line = idx + 1;
		match parse_line(raw) {
			Ok(Some(cmd)) => steps.push(Step { line, src: raw.trim().to_owned(), cmd }),
			Ok(None) => {},
			Err(message) => return Err(ScenarioError { file: file.to_owned(), line, message }),
		}
	}
	Ok(steps)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A world with one command, `run "<prompt>" [x y]`.
	#[derive(Clone, Debug, PartialEq)]
	struct Run(String, Option<Point>);

	impl fmt::Display for Run {
		fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
			f.write_str("run ")?;
			quoted(f, &self.0)?;
			if let Some([x, y]) = self.1 {
				write!(f, " {x} {y}")?;
			}
			Ok(())
		}
	}

	impl Grammar for Run {
		const FORMS: &'static [crate::grammar::Form] = &[];

		fn claim(tokens: &[Token]) -> Option<Result<Self, String>> {
			let a = Args::new(tokens)?;
			(a.head == "run").then(|| {
				let at = if a.len() == 3 {
					Some(a.point(1)?)
				} else {
					None
				};
				Ok(Self(a.args[0].text.clone(), at))
			})
		}
	}

	impl World for Run {
		type App = ();

		fn run(&self, (): &mut ()) -> Result<crate::Settle<()>, crate::CommandError> {
			Ok(crate::Settle::NONE)
		}
	}

	#[test]
	fn parses_harness_grammar() {
		let src = "size 1440 900 # boot\n\nrun \"audit \\\"auth\\\"\" 10 -2.5\nclick \
		           .backlink.sm\nclick 3 4 right shift\nkey Meta+k\ndown 5 6\nmove 7 8\nup\nwheel 0 \
		           -3 ctrl phase began lines\ndblclick .icon-btn.wide middle\nappearance \
		           dark\nreduce-motion on\ntarget popup\nmenu view.wrap\nmenu \"open \
		           #2\"\nmenu-close\n";
		let steps = parse::<Run>(src, "t.txt").unwrap();
		let cmds: Vec<_> = steps.iter().map(|s| s.cmd.clone()).collect();
		assert_eq!(cmds, [
			Command::Op(Op::Size { w: 1440.0, h: 900.0, scale: None }),
			Command::World(Run("audit \"auth\"".to_owned(), Some([10.0, -2.5]))),
			Command::Op(Op::Click {
				target: ClickTarget::Selector(".backlink.sm".to_owned()),
				clicks: 1,
				opts:   ClickOpts::default(),
			}),
			Command::Op(Op::Click {
				target: ClickTarget::At([3.0, 4.0]),
				clicks: 1,
				opts:   ClickOpts {
					button: ClickButton::Right,
					mods:   Modifiers { shift: true, ..Modifiers::default() },
				},
			}),
			Command::Op(Op::Key("Meta+k".to_owned())),
			Command::Op(Op::Down(Some([5.0, 6.0]))),
			Command::Op(Op::Move { x: 7.0, y: 8.0 }),
			Command::Op(Op::Up(None)),
			Command::Op(Op::Wheel {
				dx:   0.0,
				dy:   -3.0,
				opts: WheelOpts {
					mods: Modifiers { ctrl: true, ..Modifiers::default() },
					phase: ScrollPhase::Began,
					lines: true,
					..WheelOpts::default()
				},
			}),
			Command::Op(Op::Click {
				target: ClickTarget::Selector(".icon-btn.wide".to_owned()),
				clicks: 2,
				opts:   ClickOpts { button: ClickButton::Middle, ..ClickOpts::default() },
			}),
			Command::Op(Op::Appearance(true)),
			Command::Op(Op::ReduceMotion(true)),
			Command::Op(Op::Target("popup".to_owned())),
			Command::Op(Op::Menu("view.wrap".to_owned())),
			Command::Op(Op::Menu("open #2".to_owned())),
			Command::Op(Op::MenuClose),
		]);
		assert_eq!(steps[1].line, 3);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
	}

	#[test]
	fn haptic_reply_preserves_failure_message_and_rejects_ambiguous_answers() {
		for line in [
			"haptic-reply submitted",
			"haptic-reply 12 unsupported",
			"haptic-reply 3 failed \"feedback disabled\"",
		] {
			let command = parse_line::<Run>(line).unwrap().unwrap();
			assert_eq!(parse_line::<Run>(&command.to_string()).unwrap(), Some(command));
		}
		for line in [
			"haptic-reply",
			"haptic-reply delivered",
			"haptic-reply failed",
			"haptic-reply -1 submitted",
		] {
			assert!(parse_line::<Run>(line).is_err(), "{line}");
		}
	}

	#[test]
	fn errors_carry_file_and_line() {
		let err = parse::<Run>("move 1 2\nwait soon\n", "g.txt").unwrap_err();
		assert_eq!(err.to_string(), "g.txt:2: wait: expected number for ms, got \"soon\"");
		let line = |src| parse_line::<Run>(src).unwrap_err();
		assert_eq!(line("shot a/b"), "shot: name must match [A-Za-z0-9_.-]+, got \"a/b\"");
		assert_eq!(line("type \"open"), "unterminated string");
		assert_eq!(line("wait \"5\""), "wait: expected number for ms, got \"5\"");
		assert_eq!(line("frob"), "unknown command \"frob\"");
		assert_eq!(line("menu"), "menu: expected 1 argument(s), got 0");
		assert_eq!(line("menu-close now"), "menu-close: expected 0 argument(s), got 1");
	}

	#[test]
	fn a11y_actions_parse_with_their_values() {
		let a11y = |action, selector: &str, data| {
			Command::Op(Op::A11y { action, selector: selector.to_owned(), data })
		};
		let src = "a11y click \"#save\"\na11y set-value .search \"\"\na11y set-value input hello \
		           world\na11y replace-selected-text \"#f\" \"a \\\"b\\\"\"\na11y set-scroll-offset \
		           .list 0,-12.5\na11y set-scroll-offset .list 3 4\na11y set-text-selection \"#f \
		           input\" 2,5\na11y expand \"[role=tree] > .row\"\n";
		let cmds: Vec<_> = parse::<Run>(src, "a.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		assert_eq!(cmds, [
			a11y(Action::Click, "#save", A11yData::None),
			a11y(Action::SetValue, ".search", A11yData::Text(String::new())),
			a11y(Action::SetValue, "input", A11yData::Text("hello world".to_owned())),
			a11y(Action::ReplaceSelectedText, "#f", A11yData::Text("a \"b\"".to_owned())),
			a11y(Action::SetScrollOffset, ".list", A11yData::Offset(0.0, -12.5)),
			a11y(Action::SetScrollOffset, ".list", A11yData::Offset(3.0, 4.0)),
			a11y(Action::SetTextSelection, "#f input", A11yData::Selection(2, 5)),
			a11y(Action::Expand, "[role=tree] > .row", A11yData::None),
		]);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		assert_eq!(line("a11y click"), "a11y: expected ACTION SELECTOR [VALUE]");
		assert_eq!(line("a11y press .x"), "a11y: unknown action \"press\"");
		assert_eq!(line("a11y set-value .x"), "a11y set-value: missing value");
		assert_eq!(line("a11y focus .x now"), "a11y focus: takes no value");
		assert_eq!(
			line("a11y set-text-selection .x 1"),
			"a11y set-text-selection: expected ANCHOR,FOCUS, got \"1\""
		);
		assert_eq!(
			line("a11y set-text-selection .x 1,-2"),
			"a11y set-text-selection: bad number \"-2\""
		);
	}

	#[test]
	fn drops_and_drag_ends_parse_with_their_data() {
		let src =
			"drop .zone file /tmp/a.png file \"/tmp/b c.txt\" text \"hi \\\"x\\\"\" url \
			 https://x.dev copy\ndrop 10 20.5 text move\ndrop \"#list .row\" url u hold\ndrag-end \
			 link\ndrag-end\n";
		let cmds: Vec<_> = parse::<Run>(src, "d.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		let data = |files: &[&str], text: Option<&str>, urls: &[&str]| DragData {
			files: files.iter().map(Into::into).collect(),
			text: text.map(str::to_owned),
			urls: urls.iter().map(|u| (*u).to_owned()).collect(),
			..DragData::default()
		};
		assert_eq!(cmds, [
			Command::Op(Op::Drop {
				target: ClickTarget::Selector(".zone".to_owned()),
				data:   data(&["/tmp/a.png", "/tmp/b c.txt"], Some("hi \"x\""), &["https://x.dev"]),
				op:     Some(DropOp::Copy),
				hold:   false,
			}),
			Command::Op(Op::Drop {
				target: ClickTarget::At([10.0, 20.5]),
				data:   data(&[], Some("move"), &[]),
				op:     None,
				hold:   false,
			}),
			Command::Op(Op::Drop {
				target: ClickTarget::Selector("#list .row".to_owned()),
				data:   data(&[], None, &["u"]),
				op:     None,
				hold:   true,
			}),
			Command::Op(Op::DragEnd(Some(DropOp::Link))),
			Command::Op(Op::DragEnd(None)),
		]);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		assert_eq!(line("drop .zone"), "drop: the drag carries nothing (file, text or url)");
		assert_eq!(line("drop .zone file"), "drop: file needs a value");
		assert_eq!(line("drop .zone text a copy move"), "drop: more than one operation");
		assert_eq!(line("drop .zone text a frob"), "drop: unknown option \"frob\"");
		assert_eq!(line("drag-end maybe"), "drag-end: expected copy|move|link|none, got \"maybe\"");
	}

	#[test]
	fn gestures_parse_and_print_back() {
		let src = "pinch 100 200 1.5\npinch 10 20 0.5 steps 3\nrotate 5 6 -30\nrotate 5 6 90 steps \
		           2\nsmart-magnify 7 8\nswipe right\nswipe left 300 40\nswipe up discrete\nswipe \
		           right 1 2 discrete\nswipe down\nswipe up 10 20 to 0.5 hold\nswipe left 5 6 \
		           fingers to 0.4 hold\nswipe right fingers\nforce-click 3 4\nforce-click \".card \
		           .title\"\ntouch down 1 10 20\ntouch move 1 30 40 steps 5\ntouch move 2 1 \
		           2\ntouch up 1 30 40\ntouch cancel 2\n";
		let cmds: Vec<_> = parse::<Run>(src, "g.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		let op = Command::Op;
		let touch = |id, action| op(Op::Touch { id, action });
		let swipe = |direction, at, discrete| op(Op::Swipe { direction, at, discrete });
		assert_eq!(cmds, [
			op(Op::Pinch { at: [100.0, 200.0], scale: 1.5, steps: GESTURE_STEPS }),
			op(Op::Pinch { at: [10.0, 20.0], scale: 0.5, steps: 3 }),
			op(Op::Rotate { at: [5.0, 6.0], degrees: -30.0, steps: GESTURE_STEPS }),
			op(Op::Rotate { at: [5.0, 6.0], degrees: 90.0, steps: 2 }),
			op(Op::SmartMagnify([7.0, 8.0])),
			swipe(SwipeDirection::Right, None, false),
			swipe(SwipeDirection::Left, Some([300.0, 40.0]), false),
			swipe(SwipeDirection::Up, None, true),
			swipe(SwipeDirection::Right, Some([1.0, 2.0]), true),
			op(Op::FingerSwipe {
				direction: SwipeDirection::Down,
				at:        None,
				to:        1.0,
				hold:      false,
			}),
			op(Op::FingerSwipe {
				direction: SwipeDirection::Up,
				at:        Some([10.0, 20.0]),
				to:        0.5,
				hold:      true,
			}),
			op(Op::FingerSwipe {
				direction: SwipeDirection::Left,
				at:        Some([5.0, 6.0]),
				to:        0.4,
				hold:      true,
			}),
			op(Op::FingerSwipe {
				direction: SwipeDirection::Right,
				at:        None,
				to:        1.0,
				hold:      false,
			}),
			op(Op::ForceClick(ClickTarget::At([3.0, 4.0]))),
			op(Op::ForceClick(ClickTarget::Selector(".card .title".to_owned()))),
			touch(1, TouchAction::Down([10.0, 20.0])),
			touch(1, TouchAction::Move { to: [30.0, 40.0], steps: 5 }),
			touch(2, TouchAction::Move { to: [1.0, 2.0], steps: 1 }),
			touch(1, TouchAction::Up([30.0, 40.0])),
			touch(2, TouchAction::Cancel),
		]);
		for cmd in cmds {
			assert!(matches!(&cmd, Command::Op(op) if op.is_input()), "`{cmd}` dismisses menus");
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		assert_eq!(line("pinch 0.1"), "pinch: expected X Y SCALE [steps N]");
		assert_eq!(line("pinch 1 2 0"), "pinch: SCALE must be positive, got 0");
		assert_eq!(line("rotate 1 2 3 steps 0"), "rotate: steps must be a whole number ≥ 1, got 0");
		assert_eq!(line("rotate 1 2 3 turns 4"), "rotate: expected X Y DEGREES [steps N]");
		assert_eq!(line("smart-magnify 1"), "smart-magnify: expected 2 argument(s), got 1");
		assert_eq!(line("swipe down to 0"), "swipe: to must be in (0, 1], got 0");
		assert_eq!(line("swipe back"), "swipe: expected left|right|up|down, got \"back\"");
		for bad in ["swipe left 1", "swipe left hold", "swipe left fingers discrete"] {
			assert!(parse_line::<Run>(bad).is_err(), "`{bad}` parsed");
		}
		assert_eq!(line("force-click"), "force-click: missing argument");
		assert_eq!(line("touch down 1 2"), "touch: expected down ID X Y");
		assert_eq!(line("touch cancel"), "touch: expected cancel ID");
		assert_eq!(
			line("touch move 1 2 3 steps 1.5"),
			"touch: steps must be a whole number ≥ 1, got 1.5"
		);
		assert_eq!(line("touch down -1 2 3"), "touch: bad touch id -1");
		assert_eq!(
			line("touch tap 1 2 3"),
			"touch: expected down|up ID X Y, move ID X Y [steps N] or cancel ID"
		);
	}

	#[test]
	fn webview_reports_parse_and_print_back() {
		let src = "webview \".tn-pane.on .kit-web-page\" title \"Example Domain\"\nwebview .page url \
		           https://example.com/\nwebview .page loading 0.5\nwebview .page loading 1\nwebview \
		           .page failed \"Not \\\"found\\\"\"\nwebview .page history true false\nwebview \
		           .page focus on\nwebview .page new-window \"https://x.dev/a b\"\nwebview .page \
		           title \"\"\nwebview .page inspector-page http://127.0.0.1:9222/\nwebview .page \
		           inspector-unavailable \"Use Safari\"\nwebview .page security-key\nwebview \
		           .page media-blocked \"Install WPE WebKit\"\n";
		let cmds: Vec<_> = parse::<Run>(src, "w.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		let web =
			|selector: &str, event| Command::Op(Op::WebView { selector: selector.to_owned(), event });
		assert_eq!(cmds, [
			web(".tn-pane.on .kit-web-page", WebEvent::Title("Example Domain".to_owned())),
			web(".page", WebEvent::Url("https://example.com/".to_owned())),
			web(".page", WebEvent::Progress(0.5)),
			web(".page", WebEvent::Progress(1.0)),
			web(".page", WebEvent::Failed("Not \"found\"".to_owned())),
			web(".page", WebEvent::History { back: true, forward: false }),
			web(".page", WebEvent::Focus(true)),
			web(".page", WebEvent::NewWindow("https://x.dev/a b".to_owned())),
			web(".page", WebEvent::Title(String::new())),
			web(".page", WebEvent::Inspector(WebInspector::Page("http://127.0.0.1:9222/".to_owned()))),
			web(".page", WebEvent::Inspector(WebInspector::Unavailable("Use Safari".to_owned()))),
			web(".page", WebEvent::SecurityKey),
			web(".page", WebEvent::MediaBlocked("Install WPE WebKit".to_owned())),
		]);
		for cmd in cmds {
			assert!(matches!(&cmd, Command::Op(op) if !op.is_input()), "`{cmd}` is no input");
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		let usage = "webview: expected SELECTOR \
		             title|url|failed|new-window|inspector-page|inspector-unavailable|\
		             media-blocked \"TEXT\", loading P, history BACK FORWARD, focus on|off or \
		             security-key";
		assert_eq!(line("webview .page"), usage);
		assert_eq!(line("webview .page reload"), usage);
		assert_eq!(line("webview .page title a b"), "webview title: expected one \"TEXT\"");
		assert_eq!(line("webview .page loading 2"), "webview loading: P must be in [0, 1], got 2");
		assert_eq!(
			line("webview .page loading soon"),
			"webview loading: expected number for P, got \"soon\""
		);
		assert_eq!(
			line("webview .page history true"),
			"webview history: expected BACK FORWARD (true|false)"
		);
		assert_eq!(
			line("webview .page history yes no"),
			"webview history: expected true|false, got \"yes\""
		);
		assert_eq!(
			line("webview .page focus maybe"),
			"webview focus: expected on|off, got \"maybe\""
		);
	}

	#[test]
	fn spelling_commands_parse_and_print_back() {
		let src = "spelling helo=hello,halo \"wrld\"\nspelling\nspelling off\n";
		let cmds: Vec<_> = parse::<Run>(src, "s.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		assert_eq!(cmds, [
			Command::Op(Op::Spelling(Some(vec!["helo=hello,halo".to_owned(), "wrld".to_owned()]))),
			Command::Op(Op::Spelling(Some(Vec::new()))),
			Command::Op(Op::Spelling(None)),
		]);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
	}

	#[test]
	fn clipboard_commands_parse_and_print_back() {
		let src = "clipboard text \"hi there\" flavor com.apple.drawing /tmp/d.bin flavor \"x y\" \
		           /a\nclipboard clear\nclipboard html \"<b>b</b>\" file /f.png\n";
		let cmds: Vec<_> = parse::<Run>(src, "s.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		assert_eq!(cmds, [
			Command::Op(Op::Clipboard(ClipboardFill {
				text: Some("hi there".to_owned()),
				flavors: vec![
					("com.apple.drawing".to_owned(), "/tmp/d.bin".into()),
					("x y".to_owned(), "/a".into()),
				],
				..ClipboardFill::default()
			})),
			Command::Op(Op::Clipboard(ClipboardFill::default())),
			Command::Op(Op::Clipboard(ClipboardFill {
				html: Some("<b>b</b>".to_owned()),
				files: vec!["/f.png".into()],
				..ClipboardFill::default()
			})),
		]);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		assert!(line("clipboard").starts_with("clipboard: expected clear"));
		assert_eq!(line("clipboard flavor a"), "clipboard: flavor a needs a PATH");
		assert_eq!(line("clipboard text a text b"), "clipboard: more than one text");
	}

	#[test]
	fn record_commands_parse_and_print_back() {
		let src = "record start demo\nrecord start lapse fps 30 speed 20\nrecord start slow speed \
		           0.25\nrecord speed 4\nrecord stop\n";
		let cmds: Vec<_> = parse::<Run>(src, "r.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		let start = |name: &str, fps, speed| {
			Command::Op(Op::Record(Record::Start { name: name.to_owned(), fps, speed }))
		};
		assert_eq!(cmds, [
			start("demo", RECORD_FPS, 1.0),
			start("lapse", 30, 20.0),
			start("slow", RECORD_FPS, 0.25),
			Command::Op(Op::Record(Record::Speed(4.0))),
			Command::Op(Op::Record(Record::Stop)),
		]);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		for bad in ["record", "record start", "record stop now", "record pause"] {
			assert!(line(bad).starts_with("record: expected start NAME"), "{bad}");
		}
		assert!(line("record start a/b").starts_with("record: name must match"));
		assert!(line("record speed 0").starts_with("record: speed must be positive"));
		assert!(line("record start a fps 0").starts_with("record: fps must be a whole number"));
		assert!(line("record start a fps 241").starts_with("record: fps must be a whole number"));
		assert!(line("record start a fps 2.5").starts_with("record: fps must be a whole number"));
		assert!(line("record start a fps").starts_with("record: expected number for fps"));
		assert!(line("record start a loop 1").starts_with("record: unknown option \"loop\""));
	}

	#[test]
	fn system_commands_parse_with_their_answers() {
		let src = "dialog open /a \"/b c\"\ndialog 3 save /tmp/x.txt\ndialog cancel\ndialog button \
		           1 checked\ndialog 2 button 0\nnotification-click build done\nnotification-click \
		           \"id 2\"\nglobal-shortcut CmdOrCtrl+Shift+K\nopen-files /a.txt /b.txt\nopen-url \
		           example://open?repo=x\nsecond-instance --repo \"\" /tmp\nsecond-instance\npower \
		           lock\nshare-finish com.apple.share.Mail.compose\nshare-finish \
		           cancel\nshare-finish\nglobal-input key\nglobal-input scroll -1.5 40\npermission \
		           input-monitoring on\npermission accessibility off\n";
		let cmds: Vec<_> = parse::<Run>(src, "s.txt")
			.unwrap()
			.into_iter()
			.map(|s| s.cmd)
			.collect();
		let op = Command::Op;
		assert_eq!(cmds, [
			op(Op::Dialog {
				id:     None,
				answer: DialogAnswer::Open(vec!["/a".into(), "/b c".into()]),
			}),
			op(Op::Dialog { id: Some(3), answer: DialogAnswer::Save("/tmp/x.txt".into()) }),
			op(Op::Dialog { id: None, answer: DialogAnswer::Cancel }),
			op(Op::Dialog {
				id:     None,
				answer: DialogAnswer::Button { index: 1, checked: Some(true) },
			}),
			op(Op::Dialog {
				id:     Some(2),
				answer: DialogAnswer::Button { index: 0, checked: None },
			}),
			op(Op::NotificationClick { id: "build".to_owned(), action: Some("done".to_owned()) }),
			op(Op::NotificationClick { id: "id 2".to_owned(), action: None }),
			op(Op::GlobalShortcut("CmdOrCtrl+Shift+K".parse().unwrap())),
			op(Op::OpenFiles(vec!["/a.txt".into(), "/b.txt".into()])),
			op(Op::OpenUrl("example://open?repo=x".to_owned())),
			op(Op::SecondInstance(vec!["--repo".to_owned(), String::new(), "/tmp".to_owned()])),
			op(Op::SecondInstance(Vec::new())),
			op(Op::Power(PowerEvent::Lock)),
			op(Op::ShareFinish(Some("com.apple.share.Mail.compose".to_owned()))),
			op(Op::ShareFinish(None)),
			op(Op::ShareFinish(None)),
			op(Op::GlobalInput(GlobalInput::KeyDown)),
			op(Op::GlobalInput(GlobalInput::Scroll { dx: -1.5, dy: 40.0 })),
			op(Op::Permission { permission: Permission::InputMonitoring, granted: true }),
			op(Op::Permission { permission: Permission::Accessibility, granted: false }),
		]);
		for cmd in cmds {
			assert_eq!(parse_line::<Run>(&cmd.to_string()).unwrap(), Some(cmd));
		}
		let line = |src| parse_line::<Run>(src).unwrap_err();
		assert_eq!(
			line("dialog"),
			"dialog: expected [ID] open PATH... | save PATH | cancel | button N [checked|unchecked]"
		);
		assert_eq!(line("dialog open"), "dialog open: expected PATH... (`dialog cancel` picks none)");
		assert_eq!(line("dialog save /a /b"), "dialog save: expected one PATH");
		assert_eq!(line("dialog button x"), "dialog button: bad button index \"x\"");
		assert_eq!(line("dialog button 1 maybe"), "dialog button: expected N [checked|unchecked]");
		assert_eq!(
			line("global-shortcut Hyper+K"),
			"global-shortcut: unknown accelerator modifier `Hyper` in \"Hyper+K\""
		);
		assert_eq!(line("power nap"), "power: expected suspend|resume|lock|unlock, got \"nap\"");
		assert_eq!(line("open-files"), "open-files: expected PATH...");
		assert_eq!(
			line("share-finish a b"),
			"share-finish: expected [SERVICE|cancel], got 2 argument(s)"
		);
		assert_eq!(line("global-input scroll 1"), "global-input: expected key | scroll DX DY");
		assert_eq!(
			line("global-input scroll x 1"),
			"global-input: expected number for dx, got \"x\""
		);
		assert_eq!(
			line("permission camera on"),
			"permission: expected accessibility|input-monitoring, got \"camera\""
		);
		assert_eq!(line("permission accessibility yes"), "permission: expected on|off, got \"yes\"");
	}
}
