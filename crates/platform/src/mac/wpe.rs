//! Web views drawn by WPE WebKit ([`crate::webengine`]) instead of the
//! system's `WKWebView`: the engine installed for the user (`~/.o2/lib/abkit`),
//! the same on every desktop host. An app uses it for all its web views
//! when it is installed, or when started with `STENCIL_WEBKIT=wpe` or
//! `=agent` ([`enabled`]; any other value keeps `WKWebView`); the calls are
//! [`super::webview::WebViews`]' own.
//!
//! A page renders offscreen in its web process and hands each frame over as
//! shared memory. [`PageView`], a layer-backed view, shows the frames
//! ([`Presenter`]) and takes the page's input from `AppKit`: the mouse and
//! the wheel while the pointer is over it, the keyboard while it is first
//! responder. It sits where a `WKWebView` would, in the same clipping
//! container under the same look ([`Placement`]), so stacking, clips,
//! corners, opacity, holes and transforms are the system engine's.
//!
//! By default, and with `STENCIL_WEBKIT=agent`, the engine runs in an
//! `ABHost` child process ([`agent`]) and each web view is one of its
//! blocks. The views, the presenter and the calls are the same; what
//! differs is that there is no GLib main context here to pump, that the
//! display link ticks the host process, that the page's cursor comes as a
//! report, and that Edit commands and driven calls are the host's ops. A
//! page whose host ended opens again in a new host; once ABKit is given up
//! ([`agent::verdict`]), the app's web views are the system's: a view whose
//! page ABKit cannot serve moves there ([`Views::recover`]), and new ones
//! start there.
//!
//! Keys: plain keys go to the page as WPE key events (the US position of
//! the key and the keysym of what it types); the engine runs the Mac's key
//! bindings (⌥← moves by word, ⌘⌫ deletes to the line's start). ⌘ chords
//! pass the app's view first, as for a `WKWebView`; the Edit menu's Undo,
//! Redo, Cut, Copy, Paste and Select All reach the view as actions. Chosen
//! with their keys, the keys themselves go to the page, which sees them
//! as Safari's would and leaves them to the engine's bindings; chosen with
//! the mouse, they run the page's editing commands. A host process's
//! clipboard is the system's; the engine in this process keeps its own,
//! and the system clipboard is carried to and from it. Pages get no input
//! method composition (committed text only, as typed keys).
//!
//! A right-click (or ⌃-click) the page leaves to the engine asks for its
//! context menu, which the app shows
//! ([`WebViewEvent::ContextMenu`], placed at the pointer here). A host
//! process's page's Web Inspector opens in a window of its own
//! ([`Inspector`]): its page is a block of the host's, shown there as any
//! page is.
//!
//! The engine's GLib main context runs on the main thread without a loop of
//! its own ([`Pump`]): a helper thread waits on its descriptors and timer,
//! and the main queue dispatches what became ready.

use std::{
	cell::{Cell, RefCell},
	ffi::c_void,
	ptr::{self, NonNull},
	rc::{Rc, Weak},
	sync::LazyLock,
};

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{
	AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
	rc::Retained,
	runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
	sel,
};
use objc2_app_kit::{
	NSApplication, NSBackingStoreType, NSControlStateValueOff, NSControlStateValueOn, NSEvent,
	NSEventModifierFlags, NSEventType, NSMenu, NSMenuItem, NSResponder, NSScreen, NSTrackingArea,
	NSTrackingAreaOptions, NSView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
	CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
	CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_foundation::{
	NSNotification, NSPoint, NSProcessInfo, NSRect, NSRunLoop, NSRunLoopCommonModes, NSSize,
	NSString,
};
use objc2_io_surface::{IOSurfaceLockOptions, IOSurfaceRef};
use objc2_quartz_core::{CADisplayLink, CAShapeLayer, CATransaction, kCAGravityResize};
use stencil_input::Held;
use stencil_thread::Wake;

use super::{
	clipboard,
	cursor::{self, ns_cursor},
	input,
	view::StencilView,
	webview::{Placement, Target, WebFrame, by_rank},
};
#[cfg(feature = "webview-drive")]
use crate::webengine::drive;
use crate::{
	ClipboardData, Cursor, EditCommand, Point64, PointerButton, Rect64, WebInspector, WebNav,
	WebProxy, WebStore, WebViewEvent, WebViewId, WebViewLook, WebViewSnapshot, keycodes,
	layers::pixels,
	webengine::{
		self, Clipboard, Effects, Eraser, KeptProxy, KeptStore, Web, agent,
		engine::{self, Buttons, Caps, Clock, Engine, Format, Frame, Input, Page, Shm, Sink, Tick},
		keys,
		pump::Pump,
		webkit::Report,
	},
};
#[cfg(feature = "webview-drive")]
use crate::{WebAnswer, WebCall};

/// What draws this process's web views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Drawn {
	/// The system's `WKWebView`.
	System,
	/// WPE WebKit, loaded into this process (`STENCIL_WEBKIT=wpe`).
	Wpe,
	/// WPE WebKit in an `ABHost` child process
	/// (`STENCIL_WEBKIT=agent`, and the default when it is installed).
	Agent,
}

/// What draws this process's web views: what `STENCIL_WEBKIT` said when it
/// started (`wpe`, `agent`; any other value the system's), else the
/// installed WPE WebKit's host process when there is one
/// ([`webengine::wpe::host`]), else the system's.
fn drawn() -> Drawn {
	static DRAWN: LazyLock<Drawn> = LazyLock::new(|| match std::env::var_os("STENCIL_WEBKIT") {
		Some(engine) if engine == "wpe" => Drawn::Wpe,
		Some(engine) if engine == "agent" => Drawn::Agent,
		Some(_) => Drawn::System,
		None if webengine::wpe::host().is_some() => Drawn::Agent,
		None => Drawn::System,
	});
	*DRAWN
}

/// Whether this process draws its new web views with WPE WebKit rather
/// than `WKWebView`: the engine is installed and `STENCIL_WEBKIT` did not
/// say otherwise (in a host process, until ABKit is given up:
/// [`agent::verdict`]), or the app was started with `STENCIL_WEBKIT=wpe`
/// (the engine in this process) or `=agent`.
pub fn enabled() -> bool {
	match drawn() {
		Drawn::System => false,
		Drawn::Wpe => true,
		Drawn::Agent => agent::verdict().is_none(),
	}
}

/// Whether the engine [`enabled`] loads pages through a
/// [`WebProxy`]: the one in this process does, a host process has no proxy
/// to set.
pub fn proxies() -> bool {
	drawn() == Drawn::Wpe
}

/// Seconds on the clock of `NSEvent.timestamp` (since the system started).
pub fn now() -> f64 {
	NSProcessInfo::processInfo().systemUptime()
}

// --------------------------------------------------------------- clock

/// The tick the pages' display link fires; `None` while the engine observes
/// no refreshes (no page animates or composites; a host process: none of
/// its pages is shown).
static TICK: parking_lot::Mutex<Option<Tick>> = parking_lot::Mutex::new(None);

thread_local! {
	/// The pages' display link, on the main run loop; paused while there is
	/// no [`TICK`].
	static LINK: RefCell<Option<Retained<CADisplayLink>>> = const { RefCell::new(None) };
}

define_class!(
	/// The target of the pages' display link.
	#[unsafe(super(NSObject))]
	#[thread_kind = MainThreadOnly]
	#[name = "StencilWebClock"]
	struct WebClock;

	impl WebClock {
		#[unsafe(method(stencilWebTick:))]
		fn tick(&self, _link: &CADisplayLink) {
			let tick = *TICK.lock();
			if let Some(tick) = tick {
				tick.fire();
			}
		}
	}
);

/// The main screen and its refreshes as the pages' clock, so pages animate
/// and composite at the display's rate and phase; `None` before macOS 14,
/// whose screens have no display link (the engine's 60 Hz timer runs).
fn clock(mtm: MainThreadMarker) -> Option<Clock> {
	let screen = NSScreen::mainScreen(mtm)?;
	if !screen.respondsToSelector(sel!(displayLinkWithTarget:selector:)) {
		return None;
	}
	LINK.with_borrow_mut(|link| {
		if link.is_some() {
			return;
		}
		// SAFETY: a new object of the class defined above, which has no state.
		let target: Retained<WebClock> = unsafe { msg_send![WebClock::alloc(mtm), init] };
		let target: &AnyObject = &target;
		// SAFETY: the target implements `stencilWebTick:` taking the
		// CADisplayLink, which retains it.
		let new = unsafe { screen.displayLinkWithTarget_selector(target, sel!(stencilWebTick:)) };
		new.setPaused(true);
		// SAFETY: scheduling on the main run loop from the main thread; the
		// mode is an immutable Foundation constant.
		unsafe { new.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
		*link = Some(new);
	});
	let size = screen.frame().size;
	let hz = screen.maximumFramesPerSecond() as f64;
	Some(Clock {
		size: (size.width as i32, size.height as i32),
		scale: screen.backingScaleFactor(),
		hz: if hz >= 1.0 { hz } else { 60.0 },
		run,
	})
}

/// Starts ([`Tick`]) or stops the display link's ticks; the engine calls
/// from any thread, the link is the main thread's.
fn run(tick: Option<Tick>) {
	*TICK.lock() = tick;
	DispatchQueue::main().exec_async(|| {
		let paused = TICK.lock().is_none();
		LINK.with_borrow(|link| {
			if let Some(link) = link {
				link.setPaused(paused);
			}
		});
	});
}

// ----------------------------------------------------------- presenter

/// What a page's layer shows.
enum Shown {
	/// A copy of a shared-memory frame.
	Image(CFRetained<CGImage>),
	/// The engine's GPU buffer, as is.
	Surface {
		/// The buffer's key, for its release when another frame replaces
		/// it; `None` once the engine destroyed the buffer.
		key:     Option<usize>,
		/// The surface (a reference of the presenter's own).
		surface: CFRetained<IOSurfaceRef>,
	},
}

/// Where a page shows: its frames as the contents of its view's layer.
pub struct Presenter {
	/// The view.
	view:  Retained<PageView>,
	/// The page's rectangle (view points).
	page:  Rect64,
	/// What the layer shows.
	shown: Option<Shown>,
	/// Frames are read instead of shown until one of this aspect (width
	/// over height) comes ([`grab`](Self::grab)).
	grab:  Option<f64>,
}

impl Presenter {
	/// The page's rectangle (view points).
	pub const fn page(&self) -> Rect64 {
		self.page
	}

	/// Reads the page's next frames instead of showing them (the one shown
	/// stays) until one of `aspect` (width over height, within 2 px) comes,
	/// which goes out as [`Effects::grabbed`]; `None` shows frames again.
	pub const fn grab(&mut self, aspect: Option<f64>) {
		self.grab = aspect;
	}

	/// Shows a new frame of the page (or reads it, [`grab`](Self::grab)).
	/// The page may draw its next at once: the engine paces itself.
	pub fn frame(&mut self, frame: Frame<'_>) -> Effects {
		let _span = tracing::trace_span!("web_present").entered();
		let mut effects = Effects { frame_done: true, ..Effects::default() };
		let fits = |width: u32, height: u32, aspect: f64| {
			(f64::from(width) - aspect * f64::from(height)).abs() <= 2.0
		};
		match frame {
			Frame::Shm(shm) => {
				if let Some(aspect) = self.grab {
					effects.grabbed = fits(shm.width, shm.height, aspect).then(|| shm.still());
				} else if let Some(image) = image(&shm) {
					self.show(image.as_ref());
					self.keep(Shown::Image(image), &mut effects);
				}
			},
			Frame::IoSurface(frame) => {
				// SAFETY: the engine's live surface; the presenter keeps a
				// reference of its own.
				let surface = NonNull::new(frame.surface.cast::<IOSurfaceRef>())
					.map(|surface| unsafe { CFRetained::retain(surface) });
				match (surface, self.grab) {
					(Some(surface), None) => {
						self.show(surface.as_ref());
						self.keep(Shown::Surface { key: Some(frame.key), surface }, &mut effects);
					},
					(surface, grab) => {
						// Read (or unusable), not shown: the engine has it back.
						if let (Some(surface), Some(aspect)) = (surface, grab)
							&& fits(frame.width, frame.height, aspect)
						{
							effects.grabbed = still(&surface);
						}
						effects.release.push(frame.key);
					},
				}
			},
			// The engine has no `linux-dmabuf` buffers here.
			Frame::Dmabuf(_) => {},
		}
		effects
	}

	/// Makes `contents` (a `CGImage` or an `IOSurface`) the layer's, at once.
	fn show(&self, contents: &AnyObject) {
		if let Some(layer) = self.view.layer() {
			CATransaction::begin();
			CATransaction::setDisableActions(true);
			// SAFETY: a layer takes a `CGImage` or an `IOSurface` as its
			// contents.
			unsafe { layer.setContents(Some(contents)) };
			CATransaction::commit();
		}
	}

	/// Keeps `shown` as what the layer shows; the GPU buffer it replaces
	/// goes back to the engine.
	fn keep(&mut self, shown: Shown, effects: &mut Effects) {
		let new = match &shown {
			Shown::Surface { key, .. } => *key,
			Shown::Image(_) => None,
		};
		if let Some(Shown::Surface { key: Some(old), .. }) = self.shown.replace(shown)
			&& Some(old) != new
		{
			effects.release.push(old);
		}
	}

	/// The engine destroyed GPU buffer `key`: the layer keeps its surface,
	/// and there is nothing to release for it any more.
	pub fn gone(&mut self, gone: usize) {
		if let Some(Shown::Surface { key, .. }) = &mut self.shown
			&& *key == Some(gone)
		{
			*key = None;
		}
	}

	/// The GPU buffer the layer shows, which the engine gets back when the
	/// page closes.
	pub fn held(&self) -> Vec<usize> {
		match self.shown {
			Some(Shown::Surface { key: Some(key), .. }) => vec![key],
			_ => Vec::new(),
		}
	}

	/// A still of the frame shown; `None` before the first.
	pub fn snapshot(&self) -> Option<WebViewSnapshot> {
		match self.shown.as_ref()? {
			Shown::Image(image) => pixels(image),
			Shown::Surface { surface, .. } => still(surface),
		}
	}
}

/// `surface`'s pixels as a still, read under its lock.
fn still(surface: &IOSurfaceRef) -> Option<WebViewSnapshot> {
	// SAFETY: no seed is asked for.
	if unsafe { surface.lock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) } != 0 {
		return None;
	}
	let (width, height, stride) = (surface.width(), surface.height(), surface.bytes_per_row());
	let still = (width > 0 && height > 0 && stride >= width * 4).then(|| {
		// SAFETY: the locked surface's `stride * height` bytes, read before
		// it unlocks.
		let data = unsafe {
			std::slice::from_raw_parts(surface.base_address().as_ptr().cast::<u8>(), stride * height)
		};
		Shm {
			width: width as u32,
			height: height as u32,
			stride: stride as u32,
			format: Format::Argb8888,
			data,
		}
		.still()
	});
	// SAFETY: as for the lock.
	unsafe { surface.unlock(IOSurfaceLockOptions::ReadOnly, std::ptr::null_mut()) };
	still
}

/// `shm`'s pixels as an image for a layer (copied: the frame's memory is
/// the engine's again once the call returns).
fn image(shm: &Shm<'_>) -> Option<CFRetained<CGImage>> {
	let rows = shm.stride as usize * shm.height as usize;
	let data = CFData::from_bytes(shm.data.get(..rows)?);
	let provider = CGDataProvider::with_cf_data(Some(&data))?;
	// SAFETY: immutable CoreGraphics color-space name constant.
	let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
	// Blue first in memory: 32-bit little-endian pixels, alpha (or the
	// unused byte) in the high one.
	let alpha = match shm.format {
		Format::Argb8888 => CGImageAlphaInfo::PremultipliedFirst,
		Format::Xrgb8888 => CGImageAlphaInfo::NoneSkipFirst,
	};
	let info = CGBitmapInfo(alpha.0 | CGImageByteOrderInfo::Order32Little.0);
	// SAFETY: `data` holds `height` rows of `stride` bytes of 32-bit pixels
	// in `space`, and the provider keeps it alive.
	unsafe {
		CGImage::new(
			shm.width as usize,
			shm.height as usize,
			8,
			32,
			shm.stride as usize,
			Some(&space),
			info,
			Some(&provider),
			std::ptr::null(),
			false,
			CGColorRenderingIntent::RenderingIntentDefault,
		)
	}
}

// ---------------------------------------------------------------- view

/// Instance variables of [`PageView`].
pub struct PageIvars {
	/// Where the page reports to.
	target:        Target,
	/// The web view it shows (set once it exists).
	web:           RefCell<Weak<Web>>,
	/// Mouse buttons held over the page.
	buttons:       Cell<Buttons>,
	/// The cursor the page asks for (a host process's page says; the
	/// engine in this process does not, so its pages keep the arrow).
	cursor:        Cell<Cursor>,
	/// The primary button is down for a ⌃-click, which the page gets as
	/// the secondary button's (its context click).
	context_click: Cell<bool>,
}

define_class!(
	// SAFETY:
	// - NSView may be subclassed; it is main-thread-only, declared below.
	// - `PageView` does not implement `Drop`.
	#[unsafe(super(NSView, NSResponder, NSObject))]
	#[thread_kind = MainThreadOnly]
	#[ivars = PageIvars]
	pub struct PageView;

	// SAFETY: the method signatures match `NSView`'s and `NSResponder`'s.
	impl PageView {
		#[unsafe(method(isFlipped))]
		fn is_flipped(&self) -> bool {
			true
		}

		#[unsafe(method(acceptsFirstResponder))]
		fn accepts_first_responder(&self) -> bool {
			true
		}

		#[unsafe(method(acceptsFirstMouse:))]
		fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
			true
		}

		#[unsafe(method(becomeFirstResponder))]
		fn become_first_responder(&self) -> bool {
			self.focused(true);
			true
		}

		#[unsafe(method(resignFirstResponder))]
		fn resign_first_responder(&self) -> bool {
			self.focused(false);
			true
		}

		#[unsafe(method(mouseDown:))]
		fn mouse_down(&self, event: &NSEvent) {
			// A ⌃-click is the Mac's context click.
			let context = event.modifierFlags().contains(NSEventModifierFlags::Control);
			self.ivars().context_click.set(context);
			let button = if context { PointerButton::Secondary } else { PointerButton::Primary };
			self.button(event, button, true);
		}

		#[unsafe(method(mouseUp:))]
		fn mouse_up(&self, event: &NSEvent) {
			let button = if self.ivars().context_click.take() {
				PointerButton::Secondary
			} else {
				PointerButton::Primary
			};
			self.button(event, button, false);
		}

		#[unsafe(method(rightMouseDown:))]
		fn right_mouse_down(&self, event: &NSEvent) {
			self.button(event, PointerButton::Secondary, true);
		}

		#[unsafe(method(rightMouseUp:))]
		fn right_mouse_up(&self, event: &NSEvent) {
			self.button(event, PointerButton::Secondary, false);
		}

		#[unsafe(method(otherMouseDown:))]
		fn other_mouse_down(&self, event: &NSEvent) {
			if let Some(button) = input::other_button(event) {
				self.button(event, button, true);
			}
		}

		#[unsafe(method(otherMouseUp:))]
		fn other_mouse_up(&self, event: &NSEvent) {
			if let Some(button) = input::other_button(event) {
				self.button(event, button, false);
			}
		}

		#[unsafe(method(mouseMoved:))]
		fn mouse_moved(&self, event: &NSEvent) {
			self.motion(event);
		}

		#[unsafe(method(mouseDragged:))]
		fn mouse_dragged(&self, event: &NSEvent) {
			self.motion(event);
		}

		#[unsafe(method(rightMouseDragged:))]
		fn right_mouse_dragged(&self, event: &NSEvent) {
			self.motion(event);
		}

		#[unsafe(method(otherMouseDragged:))]
		fn other_mouse_dragged(&self, event: &NSEvent) {
			self.motion(event);
		}

		#[unsafe(method(cursorUpdate:))]
		fn cursor_update(&self, event: &NSEvent) {
			if self.shows_cursor(event.locationInWindow()) {
				ns_cursor(self.ivars().cursor.get()).set();
			}
		}

		#[unsafe(method(mouseExited:))]
		fn mouse_exited(&self, _event: &NSEvent) {
			if self.ivars().buttons.get() == 0 {
				self.feed(&Input::Leave);
			}
		}

		#[unsafe(method(scrollWheel:))]
		fn scroll_wheel(&self, event: &NSEvent) {
			let Some(web) = self.web() else {
				return;
			};
			let (x, y) = self.at(&web, event);
			let (dx, dy, _) = input::scroll_delta(event);
			let (sx, sy) = web.density();
			let held = held(event.modifierFlags());
			web.with_page(|page| {
				page.input(&Input::Scroll { x, y, dx: dx * sx, dy: dy * sy, held });
			});
		}

		#[unsafe(method(keyDown:))]
		fn key_down(&self, event: &NSEvent) {
			// The app's first where it asked ([`WebViewLook::escapes`]).
			if self.ivars().target.escaped(event) {
				return;
			}
			self.press(event);
		}

		#[unsafe(method(keyUp:))]
		fn key_up(&self, event: &NSEvent) {
			self.key(event, false);
		}

		#[unsafe(method(performKeyEquivalent:))]
		fn perform_key_equivalent(&self, event: &NSEvent) -> Bool {
			// ⌘W closes a Web Inspector's window, whose page is in no app
			// view to take it (the app's menu would close what it shows).
			let closes = self.ivars().target.view().is_none()
				&& event.modifierFlags().contains(NSEventModifierFlags::Command)
				&& event
					.charactersIgnoringModifiers()
					.is_some_and(|chars| chars.to_string() == "w");
			if let Some(window) = self.window().filter(|_| closes) {
				window.performClose(None);
				return Bool::YES;
			}
			// SAFETY: forwarding the same selector and argument to NSView.
			unsafe { msg_send![super(self), performKeyEquivalent: event] }
		}

		#[unsafe(method(flagsChanged:))]
		fn flags_changed(&self, event: &NSEvent) {
			let down = input::modifier_key_down(event.keyCode(), event.modifierFlags());
			self.key(event, down);
		}

		// The Edit menu's actions, which reach the first responder.
		#[unsafe(method(copy:))]
		fn copy(&self, _sender: Option<&AnyObject>) {
			self.edit(Edit::Copy);
		}

		#[unsafe(method(cut:))]
		fn cut(&self, _sender: Option<&AnyObject>) {
			self.edit(Edit::Cut);
		}

		#[unsafe(method(paste:))]
		fn paste(&self, _sender: Option<&AnyObject>) {
			self.edit(Edit::Paste);
		}

		#[unsafe(method(selectAll:))]
		fn select_all(&self, _sender: Option<&AnyObject>) {
			self.edit(Edit::SelectAll);
		}

		#[unsafe(method(undo:))]
		fn undo(&self, _sender: Option<&AnyObject>) {
			self.edit(Edit::Undo);
		}

		// An item of a menu of the page's own items ([`PageView::show_menu`]).
		#[unsafe(method(stencilPageMenuItem:))]
		fn page_menu_item(&self, item: &NSMenuItem) {
			let Ok(id) = u32::try_from(item.tag()) else {
				return;
			};
			if let Some(web) = self.web() {
				web.with_page(|page| {
					if let Page::Agent(page) = page {
						page.choose(id);
					}
				});
			}
		}

		#[unsafe(method(redo:))]
		fn redo(&self, _sender: Option<&AnyObject>) {
			self.edit(Edit::Redo);
		}
	}
);

/// An Edit menu action a page carries out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
	/// Copies the selection.
	Copy,
	/// Cuts the selection.
	Cut,
	/// Pastes the system clipboard.
	Paste,
	/// Selects everything.
	SelectAll,
	/// Undoes the page's last edit.
	Undo,
	/// Redoes the page's last undone edit.
	Redo,
}

impl Edit {
	/// The Edit action that carries out `command`; `None` for commands
	/// that are not the Edit menu's.
	const fn of(command: EditCommand) -> Option<Self> {
		Some(match command {
			EditCommand::Copy => Self::Copy,
			EditCommand::Cut => Self::Cut,
			EditCommand::Paste => Self::Paste,
			EditCommand::SelectAll => Self::SelectAll,
			EditCommand::Undo => Self::Undo,
			EditCommand::Redo => Self::Redo,
			_ => return None,
		})
	}
}

impl PageView {
	/// A view for the frames of the page reporting to `target`.
	fn open(target: Target, mtm: MainThreadMarker) -> Retained<Self> {
		let this = mtm.alloc::<Self>().set_ivars(PageIvars {
			target,
			web: RefCell::new(Weak::new()),
			buttons: Cell::new(0),
			cursor: Cell::new(Cursor::Default),
			context_click: Cell::new(false),
		});
		// SAFETY: `initWithFrame:` is NSView's designated initializer.
		let this: Retained<Self> = unsafe { msg_send![super(this), initWithFrame: NSRect::ZERO] };
		this.setWantsLayer(true);
		if let Some(layer) = this.layer() {
			// A frame fills the page's box, whatever it is scaled to.
			// SAFETY: an immutable Core Animation constant.
			layer.setContentsGravity(unsafe { kCAGravityResize });
		}
		let options = NSTrackingAreaOptions::MouseMoved
			| NSTrackingAreaOptions::CursorUpdate
			| NSTrackingAreaOptions::MouseEnteredAndExited
			| NSTrackingAreaOptions::ActiveAlways
			| NSTrackingAreaOptions::InVisibleRect;
		let owner: &AnyObject = &this;
		// SAFETY: the view owns the area and outlives it; no user info.
		let area = unsafe {
			NSTrackingArea::initWithRect_options_owner_userInfo(
				NSTrackingArea::alloc(),
				NSRect::ZERO,
				options,
				Some(owner),
				None,
			)
		};
		this.addTrackingArea(&area);
		this
	}

	/// Shows `cursor` while the pointer is over the page: at once when it
	/// is, and on every move over it (the host reports only changes).
	fn set_cursor(&self, cursor: Cursor) {
		if self.ivars().cursor.replace(cursor) == cursor {
			return;
		}
		let over = self
			.window()
			.is_some_and(|window| self.shows_cursor(window.mouseLocationOutsideOfEventStream()));
		if over {
			ns_cursor(cursor).set();
		}
	}

	/// Whether the page takes the pointer at `at` (window coordinates): not
	/// in a hole cut in it, nor while it takes no pointer input.
	fn shows_cursor(&self, at: NSPoint) -> bool {
		cursor::owner(self, at).is_some_and(|hit| ptr::eq(&*hit, &**self))
	}

	/// The web view it shows, while it exists.
	fn web(&self) -> Option<Rc<Web>> {
		self.ivars().web.borrow().upgrade()
	}

	/// Feeds `input` to the page.
	fn feed(&self, input: &Input) {
		if let Some(web) = self.web() {
			web.with_page(|page| page.input(input));
		}
	}

	/// Where `event` is in device px of `web`'s frames.
	fn at(&self, web: &Web, event: &NSEvent) -> (f64, f64) {
		// The page's rectangle is in the app's view, which is flipped too.
		let within = self.ivars().target.view();
		let within: Option<&NSView> = within.as_deref().map(|view| &**view);
		let p = within.map_or_else(
			|| self.convertPoint_fromView(event.locationInWindow(), None),
			|view| view.convertPoint_fromView(event.locationInWindow(), None),
		);
		web.to_page(crate::Point64 { x: p.x, y: p.y })
	}

	/// The page gained or lost the keyboard with the view.
	fn focused(&self, focused: bool) {
		if let Some(web) = self.web() {
			web.set_focused(focused);
		}
		self.ivars().target.report(WebViewEvent::Focus(focused));
	}

	/// The pointer moved (a drag included).
	fn motion(&self, event: &NSEvent) {
		let Some(web) = self.web() else {
			return;
		};
		if self.shows_cursor(event.locationInWindow()) {
			ns_cursor(self.ivars().cursor.get()).set();
		}
		let (x, y) = self.at(&web, event);
		let buttons = self.ivars().buttons.get();
		let held = held(event.modifierFlags());
		web.with_page(|page| page.input(&Input::Motion { x, y, buttons, held }));
	}

	/// `button` went down or up: a press focuses the page.
	fn button(&self, event: &NSEvent, button: PointerButton, pressed: bool) {
		let Some(web) = self.web() else {
			return;
		};
		let bit: Buttons = match button {
			PointerButton::Primary => 1,
			PointerButton::Secondary => 2,
			PointerButton::Auxiliary => 4,
			PointerButton::Back => 8,
			PointerButton::Forward => 16,
		};
		let iv = self.ivars();
		if pressed {
			iv.buttons.update(|held| held | bit);
			if let Some(window) = self.window() {
				let responder: &NSResponder = self;
				window.makeFirstResponder(Some(responder));
			}
		} else {
			iv.buttons.update(|held| held & !bit);
		}
		let (x, y) = self.at(&web, event);
		let input = Input::Button {
			x,
			y,
			button,
			pressed,
			buttons: iv.buttons.get(),
			clicks: event.clickCount().max(1) as u32,
			held: held(event.modifierFlags()),
		};
		web.with_page(|page| page.input(&input));
	}

	/// A key went down or up: the key at its US position, with the keysym
	/// of what it types (a named key's own).
	fn key(&self, event: &NSEvent, pressed: bool) {
		let code = keycodes::from_mac(event.keyCode());
		let typed = (event.r#type() != objc2_app_kit::NSEventType::FlagsChanged)
			.then(|| event.characters())
			.flatten()
			.and_then(|chars| chars.to_string().chars().next())
			.filter(|ch| !ch.is_control() && !('\u{f700}'..='\u{f8ff}').contains(ch));
		let Some(stroke) = keys::host_stroke(code, typed) else {
			tracing::debug!(?code, "a key the web engine has no keysym for");
			return;
		};
		self.feed(&Input::Key {
			code: stroke.code,
			sym: stroke.sym,
			pressed,
			text: stroke.text,
			held: held(event.modifierFlags()),
		});
	}

	/// A key went down. With ⌘ held it goes up with it: `AppKit` sends no
	/// `keyUp:` for a ⌘ chord.
	fn press(&self, event: &NSEvent) {
		self.key(event, true);
		if event
			.modifierFlags()
			.contains(NSEventModifierFlags::Command)
		{
			self.key(event, false);
		}
	}

	/// Carries out an Edit menu action in the page. Chosen with its key
	/// in a host process's page, the key goes to the page as any other:
	/// the page sees it first, then the engine's bindings run the command,
	/// on the system clipboard. Otherwise the page runs the command, and
	/// the engine in this process has the system clipboard stand in for its
	/// own.
	fn edit(&self, edit: Edit) {
		let Some(web) = self.web() else {
			return;
		};
		let command = match edit {
			Edit::Copy => c"Copy",
			Edit::Cut => c"Cut",
			Edit::Paste => c"Paste",
			Edit::SelectAll => c"SelectAll",
			Edit::Undo => c"Undo",
			Edit::Redo => c"Redo",
		};
		let key = NSApplication::sharedApplication(self.mtm())
			.currentEvent()
			.filter(|event| {
				event.r#type() == NSEventType::KeyDown
					&& event
						.modifierFlags()
						.contains(NSEventModifierFlags::Command)
			});
		web.with_page(|page| {
			if let Page::Agent(page) = page {
				if let Some(key) = key.as_deref().filter(|_| page.system_clipboard()) {
					self.press(key);
					return;
				}
				let edit = match edit {
					Edit::Copy => agent::Edit::Copy,
					Edit::Cut => agent::Edit::Cut,
					Edit::Paste => agent::Edit::Paste,
					Edit::SelectAll => agent::Edit::SelectAll,
					Edit::Undo => agent::Edit::Undo,
					Edit::Redo => agent::Edit::Redo,
				};
				page.edit(edit, Rc::new(Pasteboard));
				return;
			}
			let (Some(engine), Some(view)) = (Engine::loaded(), page.view()) else {
				return;
			};
			match edit {
				Edit::Paste => {
					let clip = clipboard::read();
					engine.stage_paste(&clip.text.unwrap_or_default(), clip.html.as_deref());
					view.edit(command);
				},
				Edit::Copy | Edit::Cut => {
					view.watch_copy(|text| {
						// `None`: nothing was selected, so the clipboard stays.
						if text.is_some() {
							clipboard::write(&ClipboardData { text, ..ClipboardData::default() });
						}
					});
					view.edit(command);
				},
				Edit::SelectAll | Edit::Undo | Edit::Redo => view.edit(command),
			}
		});
	}

	/// Shows `entries`, a menu of the page's own items (a Web Inspector's),
	/// at the pointer once the current callback returns; the item chosen
	/// goes back to the page.
	fn show_menu(&self, entries: Vec<agent::MenuEntry>) {
		let view = MainThreadBound::new(self.retain(), self.mtm());
		DispatchQueue::main().exec_async(move || {
			let Some(mtm) = MainThreadMarker::new() else {
				return;
			};
			let view = view.into_inner(mtm);
			let Some(window) = view.window() else {
				return;
			};
			let menu = view.page_menu(&entries);
			let at = view.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
			menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(&view));
		});
	}

	/// `entries` as a menu whose items send `stencilPageMenuItem:` here.
	fn page_menu(&self, entries: &[agent::MenuEntry]) -> Retained<NSMenu> {
		let mtm = self.mtm();
		let menu = NSMenu::new(mtm);
		menu.setAutoenablesItems(false);
		for entry in entries {
			let agent::MenuEntry::Item { id, label, enabled, checked, submenu } = entry else {
				menu.addItem(&NSMenuItem::separatorItem(mtm));
				continue;
			};
			let action = submenu.is_empty().then_some(sel!(stencilPageMenuItem:));
			// SAFETY: the view implements `stencilPageMenuItem:` taking the
			// sending NSMenuItem; the item references its target weakly.
			let item = unsafe {
				let item = NSMenuItem::initWithTitle_action_keyEquivalent(
					NSMenuItem::alloc(mtm),
					&NSString::from_str(label),
					action,
					&NSString::from_str(""),
				);
				let target: &AnyObject = self;
				item.setTarget(Some(target));
				item
			};
			item.setTag(*id as isize);
			item.setEnabled(*enabled);
			if let Some(checked) = checked {
				item.setState(if *checked {
					NSControlStateValueOn
				} else {
					NSControlStateValueOff
				});
			}
			if !submenu.is_empty() {
				item.setSubmenu(Some(&self.page_menu(submenu)));
			}
			menu.addItem(&item);
		}
		menu
	}

	/// Where the context menu the page asked for opens (the app's view
	/// points): at the pointer over the page, else in the page's middle
	/// (the Menu key).
	fn menu_at(&self, page: Rect64) -> Point64 {
		self
			.window()
			.zip(self.ivars().target.view())
			.map(|(window, app)| {
				let at = app.convertPoint_fromView(window.mouseLocationOutsideOfEventStream(), None);
				Point64 { x: at.x, y: at.y }
			})
			.filter(|&at| page.contains(at))
			.unwrap_or_else(|| page.center())
	}
}

/// The engines' held modifiers of `flags` (⌘ is their Super key).
const fn held(flags: NSEventModifierFlags) -> Held {
	let mods = input::modifiers(flags);
	Held { shift: mods.shift, ctrl: mods.secondary, alt: mods.alt, meta: mods.primary }
}

// --------------------------------------------------------------- views

/// The system clipboard, for a driven page's Edit commands and a host
/// process's.
struct Pasteboard;

impl Clipboard for Pasteboard {
	fn read(&self) -> ClipboardData {
		clipboard::read()
	}

	fn write(&self, data: &ClipboardData) {
		clipboard::write(data);
	}
}

// ---------------------------------------------------------- inspector

/// Where a page's [`Inspector`] is kept while it is open: in the page's
/// entry, which closes it with the page.
type InspectorSlot = Rc<RefCell<Option<Inspector>>>;

/// A host process's page's Web Inspector, in a window of its own. Its page
/// is the block the host made for the inspector, shown in the window as a
/// page is in the app's view. Closing the window closes the inspector;
/// dropping it closes both.
struct Inspector {
	/// The window.
	window:   Retained<NSWindow>,
	/// The inspector's page and its view, the window's content.
	web:      Rc<Web>,
	/// The window's delegate, kept here: the window does not retain it.
	#[expect(dead_code, reason = "held for the window, which only points at it")]
	delegate: Retained<InspectorDelegate>,
}

/// The window's first size (points).
const INSPECTOR_SIZE: NSSize = NSSize::new(1100.0, 720.0);

impl Inspector {
	/// A window titled `title` showing `inspected`, the Web Inspector of web
	/// view `id`, kept in `slot` while it is open.
	fn open(
		id: WebViewId,
		inspected: agent::Inspected,
		title: &str,
		slot: &InspectorSlot,
		mtm: MainThreadMarker,
	) -> Self {
		let style = NSWindowStyleMask::Titled
			| NSWindowStyleMask::Closable
			| NSWindowStyleMask::Miniaturizable
			| NSWindowStyleMask::Resizable;
		let content = NSRect::new(NSPoint::ZERO, INSPECTOR_SIZE);
		// SAFETY: created on the main thread; `releasedWhenClosed` is turned
		// off before anything else.
		let window = unsafe {
			NSWindow::initWithContentRect_styleMask_backing_defer(
				NSWindow::alloc(mtm),
				content,
				style,
				NSBackingStoreType::Buffered,
				false,
			)
		};
		// SAFETY: the window is kept (`Inspector::window`) and closed once.
		unsafe { window.setReleasedWhenClosed(false) };
		// Inspectors are recreated by their host; avoid AppKit encoding unused
		// restoration state.
		window.setRestorable(false);
		window.setTitle(&NSString::from_str(title));
		window.setMinSize(NSSize::new(480.0, 320.0));
		let view = PageView::open(Target::detached(id), mtm);
		window.setContentView(Some(&view));
		let rect = Rect64 {
			x:      0.0,
			y:      0.0,
			width:  content.size.width,
			height: content.size.height,
		};
		let web = web(id, view.clone(), rect, None, None);
		let cursor = {
			let view = view.clone();
			Box::new(move |cursor| view.set_cursor(cursor))
		};
		let menus = {
			let view = view.clone();
			Box::new(move |entries| view.show_menu(entries))
		};
		let page = inspected.page(closer(slot), sink(&web), cursor, menus);
		web.page.replace(Some(Page::Agent(page)));
		let delegate = InspectorDelegate::new(slot, mtm);
		window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
		window.center();
		window.makeKeyAndOrderFront(None);
		let responder: &NSResponder = &view;
		window.makeFirstResponder(Some(responder));
		let inspector = Self { window, web, delegate };
		inspector.relayout();
		inspector
	}

	/// Lays the inspector's page out for the window's content at its scale.
	fn relayout(&self) {
		let bounds = self.web.present.borrow().view.bounds();
		self.web.present.borrow_mut().page =
			Rect64 { x: 0.0, y: 0.0, width: bounds.size.width, height: bounds.size.height };
		self
			.web
			.relayout(&WebViewLook::default(), self.window.backingScaleFactor());
	}
}

impl Drop for Inspector {
	fn drop(&mut self) {
		let held = self.web.present.borrow().held();
		self.web.close(held);
		self.window.setDelegate(None);
		self.window.close();
	}
}

/// What takes inspector `slot`'s window down once its page is lost (its
/// host ended): the window closes.
fn closer(slot: &InspectorSlot) -> Report {
	let slot = Rc::downgrade(slot);
	Box::new(move |event| {
		if matches!(event, WebViewEvent::Failed(_) | WebViewEvent::Gone(_)) {
			close_later(&slot);
		}
	})
}

/// Takes the inspector out of `slot` and closes it after the current
/// callback: what asks may be its own window or page.
fn close_later(slot: &Weak<RefCell<Option<Inspector>>>) {
	let (Some(slot), Some(mtm)) = (slot.upgrade(), MainThreadMarker::new()) else {
		return;
	};
	let Some(inspector) = slot.borrow_mut().take() else {
		return;
	};
	let inspector = MainThreadBound::new(inspector, mtm);
	DispatchQueue::main().exec_async(move || {
		if let Some(mtm) = MainThreadMarker::new() {
			drop(inspector.into_inner(mtm));
		}
	});
}

define_class!(
	/// The delegate of an [`Inspector`]'s window: lays the page out when
	/// the window changes size or scale, and closes the inspector with it.
	// SAFETY:
	// - NSObject has no subclassing requirements.
	// - `InspectorDelegate` does not implement `Drop`.
	#[unsafe(super(NSObject))]
	#[thread_kind = MainThreadOnly]
	#[ivars = Weak<RefCell<Option<Inspector>>>]
	struct InspectorDelegate;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for InspectorDelegate {}

	// SAFETY: the method signatures match `NSWindowDelegate`.
	unsafe impl NSWindowDelegate for InspectorDelegate {
		#[unsafe(method(windowDidResize:))]
		fn window_did_resize(&self, _notification: &NSNotification) {
			self.relayout();
		}

		#[unsafe(method(windowDidChangeBackingProperties:))]
		fn window_did_change_backing_properties(&self, _notification: &NSNotification) {
			self.relayout();
		}

		#[unsafe(method(windowWillClose:))]
		fn window_will_close(&self, _notification: &NSNotification) {
			close_later(self.ivars());
		}
	}
);

impl InspectorDelegate {
	/// The delegate of the inspector kept in `slot`.
	fn new(slot: &InspectorSlot, mtm: MainThreadMarker) -> Retained<Self> {
		let this = mtm.alloc::<Self>().set_ivars(Rc::downgrade(slot));
		// SAFETY: `init` is NSObject's designated initializer.
		unsafe { msg_send![super(this), init] }
	}

	/// Lays the inspector's page out again, while it is open.
	fn relayout(&self) {
		if let Some(slot) = self.ivars().upgrade()
			&& let Ok(inspector) = slot.try_borrow()
			&& let Some(inspector) = inspector.as_ref()
		{
			inspector.relayout();
		}
	}
}

/// The state of web view `id`, whose page `view` shows at `rect` (view
/// points), its data kept in store directory `store` (`None`: a private
/// one) beside `family` (a proxied store's).
fn web(
	id: WebViewId,
	view: Retained<PageView>,
	rect: Rect64,
	store: Option<String>,
	family: Option<String>,
) -> Rc<Web> {
	let web = Rc::new(Web {
		id,
		store,
		family,
		page: RefCell::new(None),
		present: RefCell::new(Presenter {
			view:  view.clone(),
			page:  rect,
			shown: None,
			grab:  None,
		}),
		visible: Cell::new(true),
		layout: Cell::new((0, 0, 0.0)),
		focused: Cell::new(false),
		#[cfg(feature = "webview-drive")]
		driver: RefCell::new(None),
		grabbing: RefCell::new(None),
	});
	view.ivars().web.replace(Rc::downgrade(&web));
	web
}

/// One embedded web view.
struct Entry {
	/// Its page and where it shows.
	web:       Rc<Web>,
	/// Where it reports to.
	target:    Target,
	/// The container: shows the part of the page its clip leaves.
	frame:     Retained<WebFrame>,
	/// The page's box in `frame`.
	tilt:      Retained<NSView>,
	/// The view showing the frames, filling `tilt`.
	view:      Retained<PageView>,
	/// How it shows.
	look:      RefCell<WebViewLook>,
	/// `tilt`'s layer mask while its corners are uneven.
	corners:   RefCell<Option<Retained<CAShapeLayer>>>,
	/// `tilt`'s layer carries a transform of the page's own.
	tilted:    Cell<bool>,
	/// The address the page shows, else the one it was last asked to
	/// load: where a page opened again loads ([`Entry::reopen`]).
	address:   Rc<RefCell<String>>,
	/// The store it was made with.
	store:     KeptStore,
	/// The proxy it was made with.
	proxy:     Option<KeptProxy>,
	/// Its page's Web Inspector, while open in a window of its own.
	inspector: InspectorSlot,
}

/// What became of a web view whose engine failed its page
/// ([`Views::recover`]).
pub enum Recovery {
	/// Its page opened again in a new host, loading its address.
	Reopened,
	/// It left for the system's engine, to be made again there.
	Moved(Box<Moved>),
}

/// A web view leaving for the system's engine ([`Views::recover`]): what it
/// is made again with, and how it showed.
pub struct Moved {
	/// The address it loads.
	pub url:     String,
	/// Its rectangle (view points).
	pub rect:    Rect64,
	/// How it showed.
	pub look:    WebViewLook,
	/// Shown by the app.
	pub visible: bool,
	/// It had the keyboard.
	pub focused: bool,
	/// Its place in the stacking (the ranks of [`Views::order`]).
	pub rank:    usize,
	/// The store it was made with.
	store:       KeptStore,
	/// The proxy it was made with.
	proxy:       Option<KeptProxy>,
}

impl Moved {
	/// The store it keeps its data in.
	pub fn store(&self) -> WebStore<'_> {
		self.store.get()
	}

	/// The proxy it loads through.
	pub fn proxy(&self) -> Option<WebProxy<'_>> {
		self.proxy.as_ref().map(KeptProxy::get)
	}
}

impl Entry {
	/// How the page's views are placed and styled.
	fn placement(&self) -> Placement<'_> {
		Placement {
			frame:   &self.frame,
			tilt:    &self.tilt,
			content: &self.view,
			rect:    self.web.present.borrow().page(),
			look:    &self.look,
			corners: &self.corners,
			tilted:  &self.tilted,
		}
	}

	/// Whether its page failed for its engine's sake, not the page's: none
	/// opened (no engine loaded, no host started), or its host ended. Not
	/// while something holds the page.
	fn engine_failed(&self) -> bool {
		self
			.web
			.page
			.try_borrow_mut()
			.is_ok_and(|page| match page.as_ref() {
				None => true,
				Some(Page::Agent(page)) => page.ended(),
				Some(_) => false,
			})
	}

	/// Opens a page of a new host in place of the one that failed, laid
	/// out, shown and focused as the view is, loading its address.
	///
	/// # Errors
	/// No host starts (ABKit was given up).
	fn reopen(&self) -> Result<(), String> {
		let page = open_hosted(&self.web, &self.target, &self.address)?;
		tracing::debug!(id = self.web.id.0, "web page reopened");
		let (width, height, scale) = self.web.layout.get();
		if width > 0 {
			page.resize(width, height, scale);
		}
		page.set_visible(self.web.visible.get());
		page.set_focused(self.web.focused.get());
		let url = self.address.borrow().clone();
		if !url.is_empty() {
			page.load(&url);
		}
		drop(self.web.page.replace(Some(page)));
		Ok(())
	}

	/// Lays the page out for its rectangle and look at the window's scale.
	fn relayout(&self) {
		let scale = self
			.view
			.window()
			.map_or(1.0, |window| window.backingScaleFactor());
		self.web.relayout(&self.look.borrow(), scale);
	}

	/// Opens its host process's page's Web Inspector in a window of its
	/// own, or brings the one open to the front.
	fn inspect(&self, page: &agent::Page) {
		if let Some(inspector) = self.inspector.borrow().as_ref() {
			inspector.window.makeKeyAndOrderFront(None);
			return;
		}
		let (id, mtm) = (self.web.id, self.view.mtm());
		let title = format!("Web Inspector — {}", self.address.borrow());
		let slot = Rc::downgrade(&self.inspector);
		page.inspect(move |inspected| {
			// The page closed meanwhile, and its inspector with it; or an
			// earlier answer opened the window.
			let Some(slot) = slot.upgrade().filter(|slot| slot.borrow().is_none()) else {
				return;
			};
			match inspected {
				Ok(inspected) => {
					let inspector = Inspector::open(id, inspected, &title, &slot, mtm);
					drop(slot.borrow_mut().replace(inspector));
				},
				Err(why) => tracing::warn!(id = id.0, error = %why, "the Web Inspector did not open"),
			}
		});
	}

	/// Stops the page and takes its views out of the window, handing the
	/// keyboard back to the app's view; its Web Inspector closes.
	fn close(&self) {
		drop(self.inspector.take());
		focus(&self.view, &self.target, false);
		let held = self.web.present.borrow().held();
		self.web.close(held);
		self.frame.removeFromSuperview();
	}
}

/// Gives `view` the keyboard (`on`), or hands it back to the app's view
/// when `view` has it.
fn focus(view: &PageView, target: &Target, on: bool) {
	let Some(window) = view.window() else {
		return;
	};
	let has = window.firstResponder().is_some_and(|responder| {
		std::ptr::eq(Retained::as_ptr(&responder).cast::<c_void>(), std::ptr::from_ref(view).cast())
	});
	if on && !has {
		let responder: &NSResponder = view;
		window.makeFirstResponder(Some(responder));
	} else if !on
		&& has
		&& let Some(app) = target.view()
	{
		let responder: &NSResponder = &app;
		window.makeFirstResponder(Some(responder));
	}
}

/// A window's web views drawn by WPE WebKit.
pub struct Views(Vec<Entry>);

impl Views {
	/// None yet.
	pub const fn new() -> Self {
		Self(Vec::new())
	}

	/// Web view `id`'s entry, while it exists.
	fn entry(&self, id: WebViewId) -> Option<&Entry> {
		self.0.iter().find(|entry| entry.web.id == id)
	}

	/// Whether web view `id` is one of these.
	pub fn has(&self, id: WebViewId) -> bool {
		self.entry(id).is_some()
	}

	/// Embeds web view `id` loading `url` at `rect` in `view`, in front of
	/// the others, its data kept in `store` (through `proxy`: in the store
	/// of the proxy's realm beside it); a page that cannot exist reports
	/// why ([`WebViewEvent::Failed`]).
	pub fn create(
		&mut self,
		id: WebViewId,
		view: &StencilView,
		url: &str,
		rect: Rect64,
		store: WebStore<'_>,
		proxy: Option<WebProxy<'_>>,
	) {
		let (kept_store, kept_proxy) = (KeptStore::of(store), proxy.map(KeptProxy::of));
		let proxied = proxy.and_then(|proxy| engine::proxied_name(store, proxy));
		let (store, family) = match &proxied {
			Some(name) => (WebStore::Named(name), engine::store_dir(store)),
			None => (store, None),
		};
		let target = Target::new(id, view);
		let frame = WebFrame::open(view);
		let tilt = NSView::initWithFrame(view.mtm().alloc(), NSRect::ZERO);
		tilt.setWantsLayer(true);
		frame.addSubview(&tilt);
		let page_view = PageView::open(target.clone(), view.mtm());
		tilt.addSubview(&page_view);
		let rank = self
			.0
			.iter()
			.map(|entry| entry.frame.ivars().rank.get() + 1)
			.max()
			.unwrap_or(0);
		frame.ivars().rank.set(rank);
		let web = web(id, page_view.clone(), rect, engine::store_dir(store), family);
		let entry = Entry {
			web: Rc::clone(&web),
			target: target.clone(),
			frame,
			tilt,
			view: page_view,
			look: RefCell::new(WebViewLook::default()),
			corners: RefCell::new(None),
			tilted: Cell::new(false),
			address: Rc::new(RefCell::new(url.to_owned())),
			store: kept_store,
			proxy: kept_proxy,
			inspector: InspectorSlot::default(),
		};
		entry.placement().arrange(|_| {});
		entry.placement().restyle();
		let address = Rc::clone(&entry.address);
		self.0.push(entry);
		let page = match open(&web, &target, &address, store, proxy) {
			Ok(page) => page,
			Err(why) => {
				tracing::warn!(error = %why, "cannot create a web page");
				target.report(WebViewEvent::Failed(why));
				return;
			},
		};
		tracing::debug!(id = id.0, count = self.0.len(), store = store.kind(), "web view created");
		web.page.replace(Some(page));
		if let Some(entry) = self.entry(id) {
			entry.relayout();
		}
		if !url.is_empty() {
			web.with_page(|page| page.load(url));
		}
	}

	/// Moves web view `id` to `rect` and, with `look`, restyles it, in one
	/// arrangement.
	pub fn update(&self, id: WebViewId, rect: Rect64, look: Option<&WebViewLook>) {
		let Some(entry) = self.entry(id) else {
			return;
		};
		let mut placed = {
			let mut present = entry.web.present.borrow_mut();
			std::mem::replace(&mut present.page, rect) != rect
		};
		if let Some(look) = look {
			let mut old = entry.look.borrow_mut();
			placed |= old.clip != look.clip
				|| old.size != look.size
				|| old.transform != look.transform
				|| old.zoom != look.zoom;
			old.clone_from(look);
			entry.target.set_escapes(look.escapes);
		} else if !placed {
			return;
		}
		CATransaction::begin();
		CATransaction::setDisableActions(true);
		if placed {
			entry.placement().arrange(|_| {});
		}
		if look.is_some() {
			entry.placement().restyle();
		}
		CATransaction::commit();
		entry.relayout();
	}

	/// Stacks the web views in `order` (back to front); ones it leaves out
	/// go behind, in their current order.
	pub fn order(&self, view: &StencilView, order: &[WebViewId]) {
		for entry in &self.0 {
			let at = order.iter().position(|id| *id == entry.web.id);
			entry.frame.ivars().rank.set(at.map_or_default(|at| at + 1));
		}
		// SAFETY: the comparator only reads ranks of the view's own subviews.
		unsafe { view.sortSubviewsUsingFunction_context(by_rank, std::ptr::null_mut()) };
	}

	/// Shows or hides web view `id` (a hidden one gives up focus). A driven
	/// page draws on while hidden: its scripts wait for its frames.
	pub fn set_visible(&self, id: WebViewId, visible: bool) {
		let Some(entry) = self.entry(id) else {
			return;
		};
		if entry.web.visible.replace(visible) == visible {
			return;
		}
		if !visible {
			focus(&entry.view, &entry.target, false);
		}
		entry.frame.setHidden(!visible);
		#[cfg(feature = "webview-drive")]
		let running = visible || entry.web.driver.borrow().is_some();
		#[cfg(not(feature = "webview-drive"))]
		let running = visible;
		entry.web.with_page(|page| page.set_visible(running));
	}

	/// Loads `url` in web view `id`.
	pub fn navigate(&self, id: WebViewId, url: &str) {
		if let Some(entry) = self.entry(id) {
			url.clone_into(&mut entry.address.borrow_mut());
			entry.web.with_page(|page| page.load(url));
		}
	}

	/// Moves web view `id` through its history, reloads or stops it.
	pub fn go(&self, id: WebViewId, nav: WebNav) {
		if let Some(entry) = self.entry(id) {
			entry.web.with_page(|page| page.go(nav));
		}
	}

	/// Carries Edit command `command` (Undo, Redo, Cut, Copy, Paste, Select
	/// All) out in web view `id`'s page, as its Edit menu item does: a row
	/// of the context menu the page asked for. Other commands do nothing.
	pub fn edit(&self, id: WebViewId, command: EditCommand) {
		if let (Some(entry), Some(edit)) = (self.entry(id), Edit::of(command)) {
			entry.view.edit(edit);
		}
	}

	/// Recovers web view `id` after its page reported a failure, when the
	/// failure was its engine's ([`Entry::engine_failed`]): while ABKit is
	/// usable the page opens again in a new host, else the view leaves for
	/// the system's engine. `None` for any other failure (a page that did
	/// not load), which is the app's to hear.
	pub fn recover(&mut self, id: WebViewId) -> Option<Recovery> {
		let at = self.0.iter().position(|entry| entry.web.id == id)?;
		let entry = &self.0[at];
		if !entry.engine_failed() {
			return None;
		}
		if drawn() == Drawn::Agent && agent::verdict().is_none() {
			match entry.reopen() {
				Ok(()) => return Some(Recovery::Reopened),
				Err(why) => tracing::warn!(error = %why, "cannot reopen a web page"),
			}
		}
		let entry = self.0.remove(at);
		// Closing hands the keyboard back.
		let focused = entry.web.focused.get();
		entry.close();
		tracing::info!(id = id.0, "a web view moves to the system's engine");
		Some(Recovery::Moved(Box::new(Moved {
			url: entry.address.take(),
			rect: entry.web.present.borrow().page(),
			look: entry.look.take(),
			visible: entry.web.visible.get(),
			focused,
			rank: entry.frame.ivars().rank.get(),
			store: entry.store,
			proxy: entry.proxy,
		})))
	}

	/// Gives web view `id` the keyboard, or hands it back to the app's view.
	pub fn focus(&self, id: WebViewId, on: bool) {
		if let Some(entry) = self.entry(id) {
			focus(&entry.view, &entry.target, on);
		}
	}

	/// Reports a still of web view `id`'s frame ([`WebViewEvent::Snapshot`]);
	/// nothing before its first frame.
	pub fn snapshot(&self, id: WebViewId) {
		let Some(entry) = self.entry(id) else {
			return;
		};
		let still = entry.web.present.borrow().snapshot();
		if let Some(still) = still {
			entry.target.report(WebViewEvent::Snapshot(still));
		}
	}

	/// Opens web view `id`'s Web Inspector: a host process's page's in a
	/// window of its own (`None`), else says where it is (WPE WebKit in this
	/// process inspects pages through its server). `None` without such a
	/// view or a page.
	pub fn inspect(&self, id: WebViewId) -> Option<WebInspector> {
		let entry = self.entry(id)?;
		let page = entry.web.page.try_borrow().ok()?;
		match page.as_ref()? {
			Page::Agent(page) if page.inspectable() => {
				entry.inspect(page);
				None
			},
			page => page.inspect(),
		}
	}

	/// Erases every cookie, storage and cache entry of `store` and of the
	/// proxied stores beside it this window's pages keep theirs in (nothing
	/// for a private one), then reloads this window's pages keeping their
	/// data there. Before any page loaded the engine, the store's
	/// directories are removed; nothing in a process WPE WebKit never draws
	/// for ([`enabled`]).
	pub fn clear(&self, store: WebStore<'_>) {
		if drawn() == Drawn::System {
			return;
		}
		let Some(dir) = engine::store_dir(store) else {
			return;
		};
		let hosted = drawn() == Drawn::Agent;
		let Some(eraser) = Eraser::running(hosted) else {
			Eraser::remove(hosted, &dir);
			return;
		};
		let mut dirs = vec![dir.clone()];
		for own in self
			.0
			.iter()
			.filter(|entry| entry.web.family.as_ref() == Some(&dir))
			.filter_map(|entry| entry.web.store.clone())
		{
			if !dirs.contains(&own) {
				dirs.push(own);
			}
		}
		for dir in dirs {
			let pages: Vec<Weak<Web>> = self
				.0
				.iter()
				.filter(|entry| entry.web.store.as_ref() == Some(&dir))
				.map(|entry| Rc::downgrade(&entry.web))
				.collect();
			tracing::debug!(pages = pages.len(), "erasing website data");
			let reload = move || {
				for web in pages.iter().filter_map(Weak::upgrade) {
					web.with_page(|page| page.go(WebNav::Reload));
				}
			};
			eraser.clear(&dir, reload);
		}
	}

	/// Runs `op` on web view `id`'s page (driven from its first call on);
	/// `None` when the answer follows as [`WebViewEvent::Answer`].
	#[cfg(feature = "webview-drive")]
	pub fn call(&self, id: WebViewId, call: u64, op: WebCall) -> Option<Result<WebAnswer, String>> {
		let Some(entry) = self.entry(id) else {
			return Some(Err(format!("no web view {}", id.0)));
		};
		let web = &entry.web;
		// A host process's page is the host's to drive.
		if let Ok(page) = web.page.try_borrow()
			&& let Some(Page::Agent(page)) = page.as_ref()
		{
			return page.call(call, op, Rc::new(Pasteboard));
		}
		let Some(engine) = Engine::loaded() else {
			return Some(Err(String::from("the page did not load: no web engine")));
		};
		if web.driver.borrow().is_none() {
			let target = entry.target.clone();
			let report = Box::new(move |event| target.report(event));
			let Some(driver) = drive::Driver::new(engine, web, Rc::new(Pasteboard), report) else {
				tracing::warn!(id = id.0, "cannot start driving a web view");
				return Some(Err(String::from("the page did not load")));
			};
			web.driver.replace(Some(driver));
			if !web.visible.get() {
				web.with_page(|page| page.set_visible(true));
			}
		}
		let driver = web.driver.borrow();
		driver.as_ref().and_then(|driver| driver.call(call, op))
	}

	/// Removes web view `id`.
	pub fn destroy(&mut self, id: WebViewId) {
		if let Some(at) = self.0.iter().position(|entry| entry.web.id == id) {
			self.0.swap_remove(at).close();
			tracing::debug!(id = id.0, count = self.0.len(), "web view destroyed");
		}
	}
}

impl Drop for Views {
	fn drop(&mut self) {
		for entry in self.0.drain(..) {
			entry.close();
		}
	}
}

/// A page for `web` keeping its data in `store` and loading through
/// `proxy` when given, reporting to `target` and the address it shows to
/// `address`: the engine's in this process (loaded, and its main context
/// pumped, with the first), or a block of the host process
/// ([`open_hosted`]).
fn open(
	web: &Rc<Web>,
	target: &Target,
	address: &Rc<RefCell<String>>,
	store: WebStore<'_>,
	proxy: Option<WebProxy<'_>>,
) -> Result<Page, String> {
	if drawn() == Drawn::Agent {
		if proxy.is_some() {
			tracing::warn!("ABHost cannot proxy a page; it loads directly");
		}
		return open_hosted(web, target, address);
	}
	let caps = Caps { clock: MainThreadMarker::new().and_then(clock) };
	let engine = Engine::get(caps)?;
	Pump::start(engine.glib(), || DispatchQueue::main().exec_async(Pump::ready));
	engine.page(store, proxy, report(web, target, address), sink(web))
}

/// A block of the host process for `web`, keeping its data in `web`'s
/// store, reporting to `target` and the address it shows to `address`: the
/// host starts with the first page, and again with the first after it
/// ended.
fn open_hosted(
	web: &Rc<Web>,
	target: &Target,
	address: &Rc<RefCell<String>>,
) -> Result<Page, String> {
	let caps = Caps { clock: MainThreadMarker::new().and_then(clock) };
	let wake = Wake::new(|| DispatchQueue::main().exec_async(agent::drain));
	let host = agent::Host::get(caps, wake)?;
	let cursor = {
		let view = web.present.borrow().view.clone();
		Box::new(move |cursor| view.set_cursor(cursor))
	};
	host
		.page(web.store.as_deref(), report(web, target, address), sink(web), cursor)
		.map(Page::Agent)
}

/// Where `web`'s page reports: `target`, the address it shows kept in
/// `address` on the way, and the context menu it asks for placed at the
/// pointer.
fn report(web: &Rc<Web>, target: &Target, address: &Rc<RefCell<String>>) -> Report {
	let (web, target, address) = (Rc::downgrade(web), target.clone(), Rc::clone(address));
	Box::new(move |mut event| {
		match &mut event {
			WebViewEvent::Url(url) if !url.is_empty() => url.clone_into(&mut address.borrow_mut()),
			WebViewEvent::ContextMenu(menu) => {
				if let Some(web) = web.upgrade() {
					let present = web.present.borrow();
					menu.at = present.view.menu_at(present.page()).into();
				}
			},
			_ => {},
		}
		target.report(event);
	})
}

/// Where `web`'s frames go: its presenter, then its page for what the
/// presenter asks back.
fn sink(web: &Rc<Web>) -> Sink {
	let web = Rc::downgrade(web);
	let gone = web.clone();
	Sink {
		frame: Box::new(move |frame| {
			let Some(web) = web.upgrade() else {
				return;
			};
			let effects = web.present.borrow_mut().frame(frame);
			web.apply(effects);
		}),
		gone:  Box::new(move |key| {
			if let Some(web) = gone.upgrade() {
				web.present.borrow_mut().gone(key);
			}
		}),
	}
}
