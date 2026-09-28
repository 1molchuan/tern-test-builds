//! `StencilView`: the window's content view. A flipped, layer-backed
//! `NSView` whose backing layer is the `CAMetalLayer` the app renders into. It
//! owns the display link, the redraw timer, input translation and the
//! `NSTextInputClient` (IME) implementation, and it dispatches everything to
//! the [`App`].

use std::cell::{Cell, RefCell};

use objc2::{
	AnyThread, ClassType, DefinedClass, MainThreadOnly, Message, define_class, msg_send,
	rc::Retained,
	runtime::{AnyObject, Bool, Sel},
	sel,
};
use objc2_app_kit::{
	NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
	NSColor, NSCursor, NSEvent, NSEventModifierFlags, NSResponder, NSTextInputClient,
	NSTrackingArea, NSTrackingAreaOptions, NSView, NSViewFrameDidChangeNotification,
	NSViewLayerContentsPlacement, NSViewLayerContentsRedrawPolicy, NSWorkspace,
	NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification,
};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::{
	MainThreadMarker, NSArray, NSAttributedString, NSAttributedStringKey, NSNotification,
	NSNotificationCenter, NSObject, NSObjectProtocol, NSPoint, NSRange, NSRangePointer, NSRect,
	NSRunLoop, NSRunLoopCommonModes, NSSize, NSString, NSTimer, NSUInteger,
};
use objc2_quartz_core::{
	CACurrentMediaTime, CADisplayLink, CAFrameRateRange, CALayer, CAMetalLayer,
};

use super::{
	host::Host,
	input::{
		edit_command, key_event, modifier_key_down, modifiers, scroll_delta, scroll_phase, utf16_len,
	},
	window,
};
use crate::{
	App, Chrome, Cursor, EditCommand, Event, FrameTime, Key, MouseButton, Point, Rect, Size,
	input::utf16_to_byte,
};

/// `NSNotFound` (`NSIntegerMax`) as an `NSUInteger` range location.
const NOT_FOUND: NSUInteger = isize::MAX as NSUInteger;

/// Window options the view needs after creation.
pub struct ViewConfig {
	/// Topbar height the traffic lights are centered in.
	pub titlebar_height:  f64,
	/// Left edge of the close button.
	pub traffic_lights_x: f64,
	/// sRGB background shown by the layer before the first frame.
	pub background:       [f64; 4],
	/// Traffic lights in the topbar, or none.
	pub chrome:           Chrome,
	/// A vibrancy material shows through: the view and its layer are
	/// non-opaque over a clear background.
	pub translucent:      bool,
}

/// The app together with the host handle it is called with.
pub struct Client {
	/// The application.
	app:  Box<dyn App>,
	/// The handle passed to every callback.
	host: Host,
}

/// Host requests that must run after the app callback returns (they can
/// re-enter the view synchronously, e.g. zoom resizes it).
pub enum Deferred {
	/// `performWindowDragWithEvent:` with the mouse-down being handled.
	Drag(Retained<NSEvent>),
	/// Titlebar double-click action (zoom / minimize / nothing).
	TitlebarDoubleClick,
	/// Terminate the application.
	Quit,
}

/// Work that arrived while the app was already being called (re-entrancy).
enum Queued {
	/// An event to deliver.
	Event(Event),
	/// A resize (+ synchronous frame) to run.
	Resize,
	/// A [`Proxy::wake`](crate::Proxy::wake) to deliver.
	Wake,
}

/// Instance variables of [`StencilView`].
pub struct ViewIvars {
	/// Options from the window.
	config:                ViewConfig,
	/// The app and host; `None` before attach and while a callback runs.
	client:                RefCell<Option<Client>>,
	/// `attach` ran; before that events and resizes are dropped.
	attached:              Cell<bool>,
	/// Host actions to perform once the current callback returns.
	deferred:              RefCell<Vec<Deferred>>,
	/// Events and resizes that arrived re-entrantly.
	queued:                RefCell<Vec<Queued>>,
	/// The vsync clock; paused while no frame is requested.
	link:                  RefCell<Option<Retained<CADisplayLink>>>,
	/// The app asked for another frame.
	frame_requested:       Cell<bool>,
	/// Pending `request_frame_after` timer.
	timer:                 RefCell<Option<Retained<NSTimer>>>,
	/// `CACurrentMediaTime` at which `timer` fires.
	timer_deadline:        Cell<f64>,
	/// The `NSEvent` being dispatched (for window drags).
	current_event:         RefCell<Option<Retained<NSEvent>>>,
	/// Key-down already delivered from `performKeyEquivalent:` that AppKit
	/// will re-send to `keyDown:`.
	passed_equivalent:     RefCell<Option<Retained<NSEvent>>>,
	/// Requested cursor.
	cursor:                Cell<Cursor>,
	/// Caret rect of the focused text field; `Some` enables text input.
	caret:                 Cell<Option<Rect>>,
	/// Current IME marked text.
	marked:                RefCell<String>,
	/// IME selection inside `marked`, in UTF-16 units.
	marked_selection:      Cell<NSRange>,
	/// Tooltip currently set on the view.
	tooltip:               RefCell<Option<String>>,
	/// Inside `viewWillStartLiveResize` / `viewDidEndLiveResize`.
	live_resizing:         Cell<bool>,
	/// Entering or in full screen.
	fullscreen:            Cell<bool>,
	/// Last reported dark appearance.
	dark:                  Cell<bool>,
	/// Last reported Reduce Motion setting.
	reduce_motion:         Cell<bool>,
	/// Re-entrancy guard for traffic-light layout (it posts frame
	/// notifications we observe).
	laying_out_titlebar:   Cell<bool>,
	/// Native traffic-light spacing and group width, measured once.
	traffic_light_metrics: Cell<Option<window::TrafficLightMetrics>>,
}

impl ViewIvars {
	/// Fresh state for a view that is not attached yet.
	const fn new(config: ViewConfig) -> Self {
		Self {
			config,
			client: RefCell::new(None),
			attached: Cell::new(false),
			deferred: RefCell::new(Vec::new()),
			queued: RefCell::new(Vec::new()),
			link: RefCell::new(None),
			frame_requested: Cell::new(false),
			timer: RefCell::new(None),
			timer_deadline: Cell::new(0.0),
			current_event: RefCell::new(None),
			passed_equivalent: RefCell::new(None),
			cursor: Cell::new(Cursor::Arrow),
			caret: Cell::new(None),
			marked: RefCell::new(String::new()),
			marked_selection: Cell::new(NSRange::new(0, 0)),
			tooltip: RefCell::new(None),
			live_resizing: Cell::new(false),
			fullscreen: Cell::new(false),
			dark: Cell::new(false),
			reduce_motion: Cell::new(false),
			laying_out_titlebar: Cell::new(false),
			traffic_light_metrics: Cell::new(None),
		}
	}
}

define_class!(
	// SAFETY:
	// - NSView may be subclassed; it is main-thread-only, declared below.
	// - `StencilView` does not implement `Drop`.
	#[unsafe(super(NSView, NSResponder, NSObject))]
	#[thread_kind = MainThreadOnly]
	#[ivars = ViewIvars]
	pub struct StencilView;

	// SAFETY: every method signature matches the AppKit declaration of its
	// selector (or is a private selector only used as a target/action here).
	impl StencilView {
		#[unsafe(method(isFlipped))]
		fn is_flipped(&self) -> bool {
			true
		}

		#[unsafe(method(isOpaque))]
		fn is_opaque(&self) -> bool {
			!self.ivars().config.translucent
		}

		#[unsafe(method(acceptsFirstResponder))]
		fn accepts_first_responder(&self) -> bool {
			true
		}

		#[unsafe(method(acceptsFirstMouse:))]
		fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
			true
		}

		#[unsafe(method(mouseDownCanMoveWindow))]
		fn mouse_down_can_move_window(&self) -> bool {
			false
		}

		#[unsafe(method(wantsUpdateLayer))]
		fn wants_update_layer(&self) -> bool {
			true
		}

		#[unsafe(method_id(makeBackingLayer))]
		fn make_backing_layer(&self) -> Retained<CALayer> {
			self.create_layer()
		}

		#[unsafe(method(setFrameSize:))]
		fn set_frame_size(&self, size: NSSize) {
			let old = self.frame().size;
			// SAFETY: forwarding the same selector and argument to NSView.
			let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
			if old != size {
				self.notify_resize();
			}
		}

		#[unsafe(method(viewDidMoveToWindow))]
		fn view_did_move_to_window(&self) {
			// SAFETY: forwarding the same selector to NSView.
			let _: () = unsafe { msg_send![super(self), viewDidMoveToWindow] };
			self.update_contents_scale();
		}

		#[unsafe(method(viewDidChangeBackingProperties))]
		fn view_did_change_backing_properties(&self) {
			// SAFETY: forwarding the same selector to NSView.
			let _: () = unsafe { msg_send![super(self), viewDidChangeBackingProperties] };
			self.update_contents_scale();
			self.notify_resize();
		}

		#[unsafe(method(viewWillStartLiveResize))]
		fn view_will_start_live_resize(&self) {
			// SAFETY: forwarding the same selector to NSView.
			let _: () = unsafe { msg_send![super(self), viewWillStartLiveResize] };
			self.set_live_resizing(true);
		}

		#[unsafe(method(viewDidEndLiveResize))]
		fn view_did_end_live_resize(&self) {
			// SAFETY: forwarding the same selector to NSView.
			let _: () = unsafe { msg_send![super(self), viewDidEndLiveResize] };
			self.set_live_resizing(false);
		}

		#[unsafe(method(viewDidChangeEffectiveAppearance))]
		fn view_did_change_effective_appearance(&self) {
			// SAFETY: forwarding the same selector to NSView.
			let _: () = unsafe { msg_send![super(self), viewDidChangeEffectiveAppearance] };
			self.appearance_changed();
		}

		#[unsafe(method(updateTrackingAreas))]
		fn update_tracking_areas(&self) {
			// SAFETY: forwarding the same selector to NSView.
			let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
			self.install_tracking_area();
		}

		#[unsafe(method(cursorUpdate:))]
		fn cursor_update(&self, _event: &NSEvent) {
			ns_cursor(self.ivars().cursor.get()).set();
		}

		#[unsafe(method(mouseMoved:))]
		fn mouse_moved(&self, event: &NSEvent) {
			self.pointer_moved(event);
		}

		#[unsafe(method(mouseDragged:))]
		fn mouse_dragged(&self, event: &NSEvent) {
			self.pointer_moved(event);
		}

		#[unsafe(method(rightMouseDragged:))]
		fn right_mouse_dragged(&self, event: &NSEvent) {
			self.pointer_moved(event);
		}

		#[unsafe(method(otherMouseDragged:))]
		fn other_mouse_dragged(&self, event: &NSEvent) {
			self.pointer_moved(event);
		}

		#[unsafe(method(mouseExited:))]
		fn mouse_exited(&self, event: &NSEvent) {
			self.dispatch_ns(event, Event::PointerLeave);
		}

		#[unsafe(method(mouseDown:))]
		fn mouse_down(&self, event: &NSEvent) {
			self.pointer_button(event, MouseButton::Left, true);
		}

		#[unsafe(method(mouseUp:))]
		fn mouse_up(&self, event: &NSEvent) {
			self.pointer_button(event, MouseButton::Left, false);
		}

		#[unsafe(method(rightMouseDown:))]
		fn right_mouse_down(&self, event: &NSEvent) {
			self.pointer_button(event, MouseButton::Right, true);
		}

		#[unsafe(method(rightMouseUp:))]
		fn right_mouse_up(&self, event: &NSEvent) {
			self.pointer_button(event, MouseButton::Right, false);
		}

		#[unsafe(method(otherMouseDown:))]
		fn other_mouse_down(&self, event: &NSEvent) {
			if event.buttonNumber() == 2 {
				self.pointer_button(event, MouseButton::Middle, true);
			}
		}

		#[unsafe(method(otherMouseUp:))]
		fn other_mouse_up(&self, event: &NSEvent) {
			if event.buttonNumber() == 2 {
				self.pointer_button(event, MouseButton::Middle, false);
			}
		}

		#[unsafe(method(scrollWheel:))]
		fn scroll_wheel(&self, event: &NSEvent) {
			let (dx, dy, precise) = scroll_delta(event);
			let scroll = Event::Scroll {
				pos: self.event_pos(event),
				dx,
				dy,
				precise,
				phase: scroll_phase(event.phase()),
				momentum: scroll_phase(event.momentumPhase()),
				mods: modifiers(event.modifierFlags()),
			};
			self.dispatch_ns(event, scroll);
		}

		#[unsafe(method(magnifyWithEvent:))]
		fn magnify_with_event(&self, event: &NSEvent) {
			let magnify = Event::Magnify { pos: self.event_pos(event), delta: event.magnification() };
			self.dispatch_ns(event, magnify);
		}

		#[unsafe(method(performKeyEquivalent:))]
		fn perform_key_equivalent(&self, event: &NSEvent) -> Bool {
			if event.modifierFlags().contains(NSEventModifierFlags::Command) {
				self.ivars().passed_equivalent.replace(None);
				if self.dispatch_ns(event, key_event(event, true)) {
					return Bool::YES;
				}
				// Unconsumed: menus get it next; if nothing claims it AppKit
				// re-sends it to `keyDown:`, which must not deliver it twice.
				self.ivars().passed_equivalent.replace(Some(event.retain()));
			}
			// SAFETY: forwarding the same selector and argument to NSView.
			unsafe { msg_send![super(self), performKeyEquivalent: event] }
		}

		#[unsafe(method(keyDown:))]
		fn key_down(&self, event: &NSEvent) {
			let passed = self.ivars().passed_equivalent.take();
			let already = passed.is_some_and(|passed| std::ptr::eq(&*passed, event));
			if !already && self.dispatch_ns(event, key_event(event, true)) {
				return;
			}
			if self.ivars().caret.get().is_some() {
				let events = NSArray::from_slice(&[event]);
				self.with_event(event, || self.interpretKeyEvents(&events));
			} else {
				// SAFETY: forwarding the same selector and argument to NSView.
				let _: () = unsafe { msg_send![super(self), keyDown: event] };
			}
		}

		#[unsafe(method(keyUp:))]
		fn key_up(&self, event: &NSEvent) {
			if !self.dispatch_ns(event, key_event(event, false)) {
				// SAFETY: forwarding the same selector and argument to NSView.
				let _: () = unsafe { msg_send![super(self), keyUp: event] };
			}
		}

		#[unsafe(method(flagsChanged:))]
		fn flags_changed(&self, event: &NSEvent) {
			let code = event.keyCode();
			let flags = event.modifierFlags();
			let key = Event::Key {
				key: Key::Other(code),
				chars: String::new(),
				mods: modifiers(flags),
				repeat: false,
				down: modifier_key_down(code, flags),
			};
			if !self.dispatch_ns(event, key) {
				// SAFETY: forwarding the same selector and argument to NSView.
				let _: () = unsafe { msg_send![super(self), flagsChanged: event] };
			}
		}

		#[unsafe(method(undo:))]
		fn menu_undo(&self, _sender: Option<&AnyObject>) {
			self.dispatch(Event::Command(EditCommand::Undo));
		}

		#[unsafe(method(redo:))]
		fn menu_redo(&self, _sender: Option<&AnyObject>) {
			self.dispatch(Event::Command(EditCommand::Redo));
		}

		#[unsafe(method(cut:))]
		fn menu_cut(&self, _sender: Option<&AnyObject>) {
			self.dispatch(Event::Command(EditCommand::Cut));
		}

		#[unsafe(method(copy:))]
		fn menu_copy(&self, _sender: Option<&AnyObject>) {
			self.dispatch(Event::Command(EditCommand::Copy));
		}

		#[unsafe(method(paste:))]
		fn menu_paste(&self, _sender: Option<&AnyObject>) {
			self.dispatch(Event::Command(EditCommand::Paste));
		}

		#[unsafe(method(selectAll:))]
		fn menu_select_all(&self, _sender: Option<&AnyObject>) {
			self.dispatch(Event::Command(EditCommand::SelectAll));
		}

		#[unsafe(method(stencilDisplayTick:))]
		fn display_tick(&self, link: &CADisplayLink) {
			self.tick(link);
		}

		#[unsafe(method(stencilTimerFired:))]
		fn timer_fired(&self, timer: &NSTimer) {
			let iv = self.ivars();
			let current = iv.timer.borrow().as_ref().is_some_and(|ours| std::ptr::eq(&**ours, timer));
			if current {
				iv.timer.replace(None);
				iv.timer_deadline.set(0.0);
				self.request_frame();
			}
		}

		#[unsafe(method(stencilTitlebarFrameChanged:))]
		fn titlebar_frame_changed(&self, _notification: &NSNotification) {
			self.layout_traffic_lights();
		}

		#[unsafe(method(stencilAccessibilityChanged:))]
		fn accessibility_changed(&self, _notification: &NSNotification) {
			let on = NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
			if self.ivars().reduce_motion.replace(on) != on {
				self.dispatch(Event::ReduceMotion(on));
			}
		}
	}

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for StencilView {}

	// SAFETY: all required methods are implemented with the protocol's
	// signatures; out-pointers are checked for null before writing.
	unsafe impl NSTextInputClient for StencilView {
		#[unsafe(method(insertText:replacementRange:))]
		fn insert_text(&self, string: &AnyObject, _replacement: NSRange) {
			let text = ns_text(string);
			self.end_composition();
			if !text.is_empty() {
				self.dispatch(Event::Text(text));
			}
		}

		#[unsafe(method(doCommandBySelector:))]
		fn do_command_by_selector(&self, selector: Sel) {
			if let Some(command) = selector.name().to_str().ok().and_then(edit_command) {
				self.dispatch(Event::Command(command));
			}
		}

		#[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
		fn set_marked_text(&self, string: &AnyObject, selected: NSRange, _replacement: NSRange) {
			let text = ns_text(string);
			let iv = self.ivars();
			if text.is_empty() {
				iv.marked.borrow_mut().clear();
				iv.marked_selection.set(NSRange::new(0, 0));
				self.dispatch(Event::Preedit { text, cursor: None });
				return;
			}
			let cursor = (selected.location != NOT_FOUND).then(|| {
				let start = utf16_to_byte(&text, selected.location);
				let end = utf16_to_byte(&text, selected.location.saturating_add(selected.length));
				(start, end)
			});
			iv.marked_selection.set(if selected.location == NOT_FOUND {
				NSRange::new(utf16_len(&text), 0)
			} else {
				selected
			});
			iv.marked.replace(text.clone());
			self.dispatch(Event::Preedit { text, cursor });
		}

		#[unsafe(method(unmarkText))]
		fn unmark_text(&self) {
			let text = self.ivars().marked.take();
			if !text.is_empty() {
				self.ivars().marked_selection.set(NSRange::new(0, 0));
				self.dispatch(Event::Preedit { text: String::new(), cursor: None });
				self.dispatch(Event::Text(text));
			}
		}

		#[unsafe(method(selectedRange))]
		fn selected_range(&self) -> NSRange {
			let iv = self.ivars();
			if !iv.marked.borrow().is_empty() {
				iv.marked_selection.get()
			} else if iv.caret.get().is_some() {
				NSRange::new(0, 0)
			} else {
				NSRange::new(NOT_FOUND, 0)
			}
		}

		#[unsafe(method(markedRange))]
		fn marked_range(&self) -> NSRange {
			let marked = self.ivars().marked.borrow();
			if marked.is_empty() {
				NSRange::new(NOT_FOUND, 0)
			} else {
				NSRange::new(0, utf16_len(&marked))
			}
		}

		#[unsafe(method(hasMarkedText))]
		fn has_marked_text(&self) -> bool {
			!self.ivars().marked.borrow().is_empty()
		}

		#[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
		fn attributed_substring_for_proposed_range(
			&self,
			_range: NSRange,
			actual: NSRangePointer,
		) -> Option<Retained<NSAttributedString>> {
			if !actual.is_null() {
				// SAFETY: AppKit passes either null or a valid, writable
				// `NSRange` out-pointer.
				unsafe { actual.write(NSRange::new(NOT_FOUND, 0)) };
			}
			None
		}

		#[unsafe(method_id(validAttributesForMarkedText))]
		fn valid_attributes_for_marked_text(&self) -> Retained<NSArray<NSAttributedStringKey>> {
			NSArray::new()
		}

		#[unsafe(method(firstRectForCharacterRange:actualRange:))]
		fn first_rect_for_character_range(&self, range: NSRange, actual: NSRangePointer) -> NSRect {
			if !actual.is_null() {
				// SAFETY: AppKit passes either null or a valid, writable
				// `NSRange` out-pointer.
				unsafe { actual.write(range) };
			}
			self.caret_screen_rect()
		}

		#[unsafe(method(characterIndexForPoint:))]
		fn character_index_for_point(&self, _point: NSPoint) -> NSUInteger {
			0
		}
	}
);

impl StencilView {
	/// Creates the content view with its `CAMetalLayer` backing.
	pub(crate) fn new(mtm: MainThreadMarker, frame: NSRect, config: ViewConfig) -> Retained<Self> {
		let this = Self::alloc(mtm).set_ivars(ViewIvars::new(config));
		// SAFETY: `initWithFrame:` is NSView's designated initializer.
		let view: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: frame] };
		view.setLayerContentsPlacement(NSViewLayerContentsPlacement::TopLeft);
		view.setLayerContentsRedrawPolicy(NSViewLayerContentsRedrawPolicy::Never);
		view.setWantsLayer(true);
		view
	}

	/// The view's backing layer as the `CAMetalLayer` created by
	/// `makeBackingLayer`.
	pub(crate) fn metal_layer(&self) -> Option<Retained<CAMetalLayer>> {
		self
			.layer()
			.and_then(|layer| layer.downcast::<CAMetalLayer>().ok())
	}

	/// Installs the app, starts the frame clock and observers, and runs
	/// `attached` followed by the first resize + frame.
	pub(crate) fn attach(&self, app: Box<dyn App>, host: Host) {
		let iv = self.ivars();
		iv.dark.set(self.is_dark());
		iv.reduce_motion
			.set(NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion());
		self.start_display_link();
		let center = NSWorkspace::sharedWorkspace().notificationCenter();
		let observer: &AnyObject = self;
		// SAFETY: the observer implements the selector taking an
		// NSNotification and is never deallocated (the process ends with the
		// window); the notification name is an immutable AppKit constant.
		unsafe {
			center.addObserver_selector_name_object(
				observer,
				sel!(stencilAccessibilityChanged:),
				Some(NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
				None,
			);
		}
		iv.client.replace(Some(Client { app, host }));
		iv.attached.set(true);
		self.with_client(|app, host| app.attached(host));
		self.notify_resize();
	}

	/// Stops the display link and timer when the window closes and drops the
	/// app (right away, or when its running callback returns).
	pub(crate) fn detach(&self) {
		let iv = self.ivars();
		iv.attached.set(false);
		if let Some(link) = iv.link.replace(None) {
			link.invalidate();
		}
		if let Some(timer) = iv.timer.replace(None) {
			timer.invalidate();
		}
		let client = iv.client.take();
		drop(client);
	}

	/// Observes frame changes of the titlebar views AppKit re-lays out, so
	/// the traffic lights can be put back.
	pub(crate) fn observe_titlebar_frames(&self, views: &[Retained<NSView>]) {
		let center = NSNotificationCenter::defaultCenter();
		let observer: &AnyObject = self;
		for view in views {
			view.setPostsFrameChangedNotifications(true);
			let object: &AnyObject = view;
			// SAFETY: the observer implements the selector taking an
			// NSNotification and outlives the observed views; the name is an
			// immutable AppKit constant.
			unsafe {
				center.addObserver_selector_name_object(
					observer,
					sel!(stencilTitlebarFrameChanged:),
					Some(NSViewFrameDidChangeNotification),
					Some(object),
				);
			}
		}
	}

	/// Re-positions the traffic lights (no-op in full screen or while a
	/// layout is already in progress).
	pub(crate) fn layout_traffic_lights(&self) {
		let iv = self.ivars();
		if iv.config.chrome == Chrome::None
			|| iv.fullscreen.get()
			|| iv.laying_out_titlebar.replace(true)
		{
			return;
		}
		if let Some(window) = self.window() {
			window::layout_traffic_lights(
				&window,
				iv.config.titlebar_height,
				iv.config.traffic_lights_x,
				&iv.traffic_light_metrics,
			);
		}
		iv.laying_out_titlebar.set(false);
	}

	/// Leading width the topbar reserves for the traffic lights, derived
	/// from the configured placement (0 in full screen or without chrome).
	pub(crate) fn traffic_lights_inset(&self) -> f64 {
		let iv = self.ivars();
		if iv.config.chrome == Chrome::None || iv.fullscreen.get() {
			return 0.0;
		}
		self
			.window()
			.and_then(|window| window::traffic_light_metrics(&window, &iv.traffic_light_metrics))
			.map_or(0.0, |metrics| metrics.inset(iv.config.traffic_lights_x))
	}

	/// Records a full-screen transition and tells the app.
	pub(crate) fn set_fullscreen(&self, on: bool) {
		if self.ivars().fullscreen.replace(on) != on {
			self.dispatch(Event::Fullscreen(on));
		}
		if !on {
			self.layout_traffic_lights();
		}
	}

	/// Entering or in full screen.
	pub(crate) fn is_fullscreen(&self) -> bool {
		self.ivars().fullscreen.get()
	}

	/// Inside a live resize.
	pub(crate) fn live_resizing(&self) -> bool {
		self.ivars().live_resizing.get()
	}

	/// Last known dark-appearance state.
	pub(crate) fn dark_appearance(&self) -> bool {
		self.ivars().dark.get()
	}

	/// Last known Reduce Motion state.
	pub(crate) fn reduce_motion(&self) -> bool {
		self.ivars().reduce_motion.get()
	}

	/// Requests a display-link frame.
	pub(crate) fn request_frame(&self) {
		let iv = self.ivars();
		iv.frame_requested.set(true);
		if let Some(link) = iv.link.borrow().as_ref() {
			link.setPaused(false);
		}
	}

	/// Requests a frame after `seconds`; an earlier pending deadline wins.
	pub(crate) fn request_frame_after(&self, seconds: f64) {
		if seconds <= 0.0 {
			self.request_frame();
			return;
		}
		let iv = self.ivars();
		let due = CACurrentMediaTime() + seconds;
		if iv.timer.borrow().is_some() && iv.timer_deadline.get() <= due {
			return;
		}
		if let Some(old) = iv.timer.replace(None) {
			old.invalidate();
		}
		let target: &AnyObject = self;
		// SAFETY: the target implements `stencilTimerFired:` taking the
		// NSTimer, and the timer retains it until it fires or is invalidated.
		let timer = unsafe {
			NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(
				seconds,
				target,
				sel!(stencilTimerFired:),
				None,
				false,
			)
		};
		// SAFETY: scheduling on the main run loop from the main thread; the
		// mode is an immutable Foundation constant.
		unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
		iv.timer_deadline.set(due);
		iv.timer.replace(Some(timer));
	}

	/// Sets the cursor shape and applies it immediately.
	pub(crate) fn set_cursor(&self, cursor: Cursor) {
		self.ivars().cursor.set(cursor);
		ns_cursor(cursor).set();
	}

	/// The `NSEvent` currently being dispatched, if any.
	pub(crate) fn current_event(&self) -> Option<Retained<NSEvent>> {
		self.ivars().current_event.borrow().clone()
	}

	/// Queues a host action to run after the current callback.
	pub(crate) fn defer(&self, action: Deferred) {
		self.ivars().deferred.borrow_mut().push(action);
	}

	/// Enables (`Some`, with the caret rect in view coordinates) or disables
	/// text input.
	pub(crate) fn set_text_input(&self, caret: Option<Rect>) {
		let iv = self.ivars();
		let previous = iv.caret.replace(caret);
		let context = self.inputContext();
		if caret.is_some() {
			if previous.is_none()
				&& let Some(window) = self.window()
			{
				window.makeFirstResponder(Some(self));
			}
			if previous != caret
				&& let Some(context) = context
			{
				context.invalidateCharacterCoordinates();
			}
		} else if previous.is_some() {
			let had_marked = !iv.marked.take().is_empty();
			iv.marked_selection.set(NSRange::new(0, 0));
			if had_marked && let Some(context) = context {
				context.discardMarkedText();
			}
		}
	}

	/// Sets the native tooltip (skipped when unchanged so AppKit's hover
	/// timer is not reset every frame).
	pub(crate) fn set_tooltip(&self, text: Option<&str>) {
		let iv = self.ivars();
		if iv.tooltip.borrow().as_deref() == text {
			return;
		}
		iv.tooltip.replace(text.map(str::to_owned));
		self.setToolTip(text.map(NSString::from_str).as_deref());
	}

	/// Whether the effective appearance is Dark Aqua.
	fn is_dark(&self) -> bool {
		// SAFETY: immutable AppKit appearance-name constants.
		let (aqua, dark) = unsafe { (NSAppearanceNameAqua, NSAppearanceNameDarkAqua) };
		let names = NSArray::from_slice(&[aqua, dark]);
		self
			.effectiveAppearance()
			.bestMatchFromAppearancesWithNames(&names)
			.is_some_and(|best| &*best == dark)
	}

	/// Emits [`Event::Appearance`] when dark mode flipped.
	fn appearance_changed(&self) {
		let dark = self.is_dark();
		if self.ivars().dark.replace(dark) != dark {
			self.dispatch(Event::Appearance { dark });
		}
	}

	/// Builds the sRGB `CAMetalLayer` returned from `makeBackingLayer`:
	/// opaque over the window background, or non-opaque and clear over a
	/// vibrancy material.
	fn create_layer(&self) -> Retained<CALayer> {
		let config = &self.ivars().config;
		let layer = CAMetalLayer::new();
		layer.setOpaque(!config.translucent);
		// SAFETY: immutable CoreGraphics color-space name constant.
		let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
		layer.setColorspace(srgb.as_deref());
		let [r, g, b, a] = if config.translucent {
			[0.0; 4]
		} else {
			config.background
		};
		layer.setBackgroundColor(Some(
			&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a).CGColor(),
		));
		if let Some(window) = self.window() {
			layer.setContentsScale(window.backingScaleFactor());
		}
		layer.into_super()
	}

	/// Keeps the layer's `contentsScale` equal to the window's backing scale.
	fn update_contents_scale(&self) {
		if let (Some(window), Some(layer)) = (self.window(), self.layer()) {
			layer.setContentsScale(window.backingScaleFactor());
		}
	}

	/// Live-resize bookkeeping: transactional presents keep the Metal
	/// contents in lock-step with the window frame.
	fn set_live_resizing(&self, on: bool) {
		self.ivars().live_resizing.set(on);
		if let Some(layer) = self.metal_layer() {
			layer.setPresentsWithTransaction(on);
		}
		if !on {
			self.request_frame();
		}
	}

	/// Creates the paused display link on the main run loop.
	fn start_display_link(&self) {
		let target: &AnyObject = self;
		// SAFETY: the target implements `stencilDisplayTick:` taking the
		// CADisplayLink.
		let link = unsafe { self.displayLinkWithTarget_selector(target, sel!(stencilDisplayTick:)) };
		link.setPaused(true);
		link.setPreferredFrameRateRange(CAFrameRateRange::new(60.0, 120.0, 120.0));
		// SAFETY: scheduling on the main run loop from the main thread; the
		// mode is an immutable Foundation constant.
		unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
		self.ivars().link.replace(Some(link));
	}

	/// Display-link tick: one `frame`, then pause unless another was
	/// requested.
	fn tick(&self, link: &CADisplayLink) {
		let iv = self.ivars();
		if !iv.frame_requested.get() || !iv.attached.get() {
			link.setPaused(true);
			return;
		}
		iv.frame_requested.set(false);
		let time = FrameTime { now: CACurrentMediaTime(), target: link.targetTimestamp() };
		if self
			.with_client(|app, host| app.frame(host, time))
			.is_none()
		{
			iv.frame_requested.set(true);
		}
		link.setPaused(!iv.frame_requested.get());
	}

	/// Size or scale changed: `resized` then a synchronous `frame`.
	fn notify_resize(&self) {
		let iv = self.ivars();
		if !iv.attached.get() {
			return;
		}
		let Some(window) = self.window() else { return };
		// AppKit resets the buttons while resizing; put them back first so
		// the synchronous frame and the native buttons agree.
		self.layout_traffic_lights();
		let scale = window.backingScaleFactor();
		let bounds = self.bounds().size;
		let size = Size { width: bounds.width, height: bounds.height };
		let requested = iv.frame_requested.replace(false);
		let now = CACurrentMediaTime();
		let ran = self.with_client(|app, host| {
			app.resized(host, size, scale);
			app.frame(host, FrameTime { now, target: now });
		});
		if ran.is_none() {
			iv.frame_requested.set(requested);
			iv.queued.borrow_mut().push(Queued::Resize);
			return;
		}
		if let Some(link) = iv.link.borrow().as_ref() {
			link.setPaused(!iv.frame_requested.get());
		}
	}

	/// Runs `f` with the app and host, then performs deferred work. Returns
	/// `None` when the app is already running a callback (re-entrancy).
	fn with_client<R>(&self, f: impl FnOnce(&mut dyn App, &mut Host) -> R) -> Option<R> {
		let mut client = self.ivars().client.borrow_mut().take()?;
		let result = f(client.app.as_mut(), &mut client.host);
		self.restore_client(client);
		Some(result)
	}

	/// Puts the client back and drains deferred actions and queued work;
	/// drops it instead when the window closed during the callback.
	fn restore_client(&self, client: Client) {
		if !self.ivars().attached.get() {
			drop(client);
			self.ivars().deferred.borrow_mut().clear();
			self.ivars().queued.borrow_mut().clear();
			return;
		}
		self.ivars().client.replace(Some(client));
		loop {
			let deferred = std::mem::take(&mut *self.ivars().deferred.borrow_mut());
			let queued = std::mem::take(&mut *self.ivars().queued.borrow_mut());
			if deferred.is_empty() && queued.is_empty() {
				break;
			}
			for action in deferred {
				self.perform(action);
			}
			for work in queued {
				match work {
					Queued::Event(event) => {
						self.dispatch(event);
					},
					Queued::Resize => self.notify_resize(),
					Queued::Wake => self.wake(),
				}
			}
		}
	}

	/// Executes a deferred host action.
	fn perform(&self, action: Deferred) {
		match action {
			Deferred::Drag(event) => {
				if let Some(window) = self.window() {
					window.performWindowDragWithEvent(&event);
				}
			},
			Deferred::TitlebarDoubleClick => {
				if let Some(window) = self.window() {
					window::titlebar_double_click(&window);
				}
			},
			Deferred::Quit => NSApplication::sharedApplication(self.mtm()).terminate(None),
		}
	}

	/// Delivers a [`Proxy::wake`](crate::Proxy::wake) to the app (queued when
	/// a callback is running).
	pub(crate) fn wake(&self) {
		if !self.ivars().attached.get() {
			return;
		}
		if self.with_client(|app, host| app.wake(host)).is_none() {
			self.ivars().queued.borrow_mut().push(Queued::Wake);
		}
	}

	/// Delivers an event to the app; returns whether it was consumed.
	pub(crate) fn dispatch(&self, event: Event) -> bool {
		let iv = self.ivars();
		if !iv.attached.get() {
			return false;
		}
		let taken = iv.client.borrow_mut().take();
		let Some(mut client) = taken else {
			iv.queued.borrow_mut().push(Queued::Event(event));
			return false;
		};
		let consumed = client.app.event(&mut client.host, event);
		self.restore_client(client);
		consumed
	}

	/// Runs `f` with `event` recorded as the event being dispatched.
	fn with_event<R>(&self, event: &NSEvent, f: impl FnOnce() -> R) -> R {
		let previous = self.ivars().current_event.replace(Some(event.retain()));
		let result = f();
		self.ivars().current_event.replace(previous);
		result
	}

	/// [`dispatch`](Self::dispatch) while `ns_event` is the current event.
	fn dispatch_ns(&self, ns_event: &NSEvent, event: Event) -> bool {
		self.with_event(ns_event, || self.dispatch(event))
	}

	/// Event location in view points (top-left origin).
	fn event_pos(&self, event: &NSEvent) -> Point {
		let p = self.convertPoint_fromView(event.locationInWindow(), None);
		Point { x: p.x, y: p.y }
	}

	/// Mouse press or release.
	fn pointer_button(&self, event: &NSEvent, button: MouseButton, down: bool) {
		let pos = self.event_pos(event);
		let mods = modifiers(event.modifierFlags());
		let pointer = if down {
			Event::PointerDown { pos, button, clicks: event.clickCount().max(0) as u32, mods }
		} else {
			Event::PointerUp { pos, button, mods }
		};
		self.dispatch_ns(event, pointer);
	}

	/// Hover or drag movement.
	fn pointer_moved(&self, event: &NSEvent) {
		ns_cursor(self.ivars().cursor.get()).set();
		let moved = Event::PointerMove {
			pos:     self.event_pos(event),
			pressed: NSEvent::pressedMouseButtons() & 0b111 != 0,
			mods:    modifiers(event.modifierFlags()),
		};
		self.dispatch_ns(event, moved);
	}

	/// Replaces the tracking area covering the visible rect.
	fn install_tracking_area(&self) {
		for area in self.trackingAreas().to_vec() {
			self.removeTrackingArea(&area);
		}
		let options = NSTrackingAreaOptions::MouseMoved
			| NSTrackingAreaOptions::MouseEnteredAndExited
			| NSTrackingAreaOptions::CursorUpdate
			| NSTrackingAreaOptions::ActiveAlways
			| NSTrackingAreaOptions::InVisibleRect;
		let owner: &AnyObject = self;
		// SAFETY: the owner implements the mouse-tracking responder methods
		// and outlives the tracking area (it owns it).
		let area = unsafe {
			NSTrackingArea::initWithRect_options_owner_userInfo(
				NSTrackingArea::alloc(),
				NSRect::ZERO,
				options,
				Some(owner),
				None,
			)
		};
		self.addTrackingArea(&area);
	}

	/// Ends an IME composition before committed text arrives.
	fn end_composition(&self) {
		let had_marked = !self.ivars().marked.take().is_empty();
		self.ivars().marked_selection.set(NSRange::new(0, 0));
		if had_marked {
			self.dispatch(Event::Preedit { text: String::new(), cursor: None });
		}
	}

	/// The focused field's caret rect in screen coordinates (IME candidate
	/// window placement).
	fn caret_screen_rect(&self) -> NSRect {
		let caret = self.ivars().caret.get().unwrap_or_default();
		let local =
			NSRect::new(NSPoint::new(caret.x, caret.y), NSSize::new(caret.width, caret.height));
		let in_window = self.convertRect_toView(local, None);
		self
			.window()
			.map_or(NSRect::ZERO, |window| window.convertRectToScreen(in_window))
	}
}

/// The `NSCursor` for a [`Cursor`]; `ZoomIn` needs macOS 15's
/// `zoomInCursor` and falls back to the arrow.
fn ns_cursor(cursor: Cursor) -> Retained<NSCursor> {
	match cursor {
		Cursor::Arrow => NSCursor::arrowCursor(),
		Cursor::Pointer => NSCursor::pointingHandCursor(),
		Cursor::Text => NSCursor::IBeamCursor(),
		Cursor::Grab => NSCursor::openHandCursor(),
		Cursor::Grabbing => NSCursor::closedHandCursor(),
		Cursor::Crosshair => NSCursor::crosshairCursor(),
		Cursor::NotAllowed => NSCursor::operationNotAllowedCursor(),
		Cursor::ZoomIn => {
			if NSCursor::class().class_method(sel!(zoomInCursor)).is_some() {
				NSCursor::zoomInCursor()
			} else {
				NSCursor::arrowCursor()
			}
		},
	}
}

/// Text of an `NSString` or `NSAttributedString` passed by the input system.
fn ns_text(object: &AnyObject) -> String {
	if let Some(attributed) = object.downcast_ref::<NSAttributedString>() {
		attributed.string().to_string()
	} else if let Some(string) = object.downcast_ref::<NSString>() {
		string.to_string()
	} else {
		String::new()
	}
}
