//! Application and window setup: `NSApplication` + delegate (with the Dock
//! menu and open requests), the standard menu bar, the `NSWindow`s +
//! delegates (kept in a main-thread registry until they close, which also
//! routes app-level events), and the traffic-light placement that
//! integrates the native window buttons into the app's topbar (or hides
//! them for the app's own).

use std::{
	cell::{Cell, RefCell},
	mem::ManuallyDrop,
};

use dispatch2::DispatchQueue;
use objc2::{
	DefinedClass, MainThreadOnly, define_class, msg_send,
	rc::Retained,
	runtime::{Bool, ProtocolObject},
};
use objc2_app_kit::{
	NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
	NSBackingStoreType, NSButton, NSColor, NSFloatingWindowLevel, NSMenu, NSScreen, NSView,
	NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView,
	NSWindow, NSWindowButton, NSWindowDelegate, NSWindowOcclusionState, NSWindowStyleMask,
	NSWindowTabbingMode, NSWindowTitleVisibility,
};
use objc2_foundation::{
	MainThreadMarker, NSArray, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
	NSString, NSURL, NSUserDefaults, ns_string,
};

use super::{
	app_events, dock,
	host::{Host, Window},
	menu, system,
	view::{StencilView, ViewConfig},
};
use crate::{App, Chrome, Event, Level, Material, Point, Rect, WindowOptions};

/// An open window and its delegate (the window only weakly references its
/// delegate).
struct OpenWindow {
	/// The window.
	window:   Retained<NSWindow>,
	/// Its delegate.
	delegate: Retained<WindowDelegate>,
}

thread_local! {
	/// Every open window, main thread only; an entry leaves when its window
	/// closes. Never dropped: the process exits with its windows.
	static OPEN_WINDOWS: ManuallyDrop<RefCell<Vec<OpenWindow>>> =
		const { ManuallyDrop::new(RefCell::new(Vec::new())) };
}

/// Every open window's view whose app is attached, in opening order: the
/// recipients of app-wide events.
pub fn open_views() -> Vec<Retained<StencilView>> {
	OPEN_WINDOWS.with(|open| {
		open
			.borrow()
			.iter()
			.map(|entry| entry.delegate.ivars().clone())
			.filter(|view| view.is_attached())
			.collect()
	})
}

/// The key window's view when the key window is one of the app's, else the
/// first open window's (skipping closing windows): the recipient of
/// app-level events.
pub fn front_view(mtm: MainThreadMarker) -> Option<Retained<StencilView>> {
	let key = NSApplication::sharedApplication(mtm).keyWindow();
	OPEN_WINDOWS.with(|open| {
		let open = open.borrow();
		let attached = || {
			open
				.iter()
				.filter(|entry| entry.delegate.ivars().is_attached())
		};
		attached()
			.find(|entry| key.as_deref() == Some(&*entry.window))
			.or_else(|| attached().next())
			.map(|entry| entry.delegate.ivars().clone())
	})
}

/// Gap between the zoom button and the first topbar control.
const TRAFFIC_LIGHTS_TRAILING_GAP: f64 = 12.0;

/// Native spacing between traffic-light buttons, if it cannot be measured.
const FALLBACK_BUTTON_STRIDE: f64 = 20.0;

/// Native button width, if it cannot be measured.
const FALLBACK_BUTTON_WIDTH: f64 = 14.0;

/// Native traffic-light geometry, measured once from AppKit's own layout.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrafficLightMetrics {
	/// Distance between the left edges of adjacent buttons.
	pub stride:      f64,
	/// Close button's left edge to the zoom button's right edge.
	pub group_width: f64,
}

impl TrafficLightMetrics {
	/// Measures the native spacing and group width from the buttons' current
	/// frames (AppKit's positions, before any re-placement).
	fn measure(buttons: &[Retained<NSButton>; 3]) -> Self {
		let close = buttons[0].frame();
		let zoom = buttons[2].frame();
		let stride = buttons[1].frame().origin.x - close.origin.x;
		let stride = if stride > 0.0 {
			stride
		} else {
			FALLBACK_BUTTON_STRIDE
		};
		let width = if zoom.size.width > 0.0 {
			zoom.size.width
		} else {
			FALLBACK_BUTTON_WIDTH
		};
		Self { stride, group_width: 2.0 * stride + width }
	}

	/// Leading width the topbar reserves when the close button's left edge
	/// sits at `x`.
	pub fn inset(self, x: f64) -> f64 {
		x + self.group_width + TRAFFIC_LIGHTS_TRAILING_GAP
	}
}

/// The window's traffic-light metrics, measuring them on first use.
pub fn traffic_light_metrics(
	window: &NSWindow,
	cache: &Cell<Option<TrafficLightMetrics>>,
) -> Option<TrafficLightMetrics> {
	if let Some(metrics) = cache.get() {
		return Some(metrics);
	}
	let metrics = TrafficLightMetrics::measure(&traffic_lights(window)?);
	cache.set(Some(metrics));
	Some(metrics)
}

/// Sets up the application and runs the AppKit event loop; exits the
/// process when it stops.
pub fn run(options: WindowOptions, app: Box<dyn App>) -> ! {
	let mtm =
		MainThreadMarker::new().expect("stencil_platform::run must be called on the main thread");
	crate::thread::user_interactive();
	let ns_app = NSApplication::sharedApplication(mtm);
	ns_app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
	tracing::info!("app launched");
	crate::launch_mark("appkit");
	NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
	menu::install_standard(mtm);
	crate::launch_mark("menus");
	app_events::install(mtm);
	system::install(mtm);
	let delegate = AppDelegate::new(mtm, options, app);
	ns_app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
	crate::launch_mark("platform");
	ns_app.run();
	drop(delegate);
	std::process::exit(0)
}

/// Instance variables of [`AppDelegate`].
struct AppDelegateIvars {
	/// First window's options and app, consumed as launching finishes.
	pending: RefCell<Option<(WindowOptions, Box<dyn App>)>>,
}

define_class!(
	// SAFETY:
	// - NSObject has no subclassing requirements.
	// - `AppDelegate` does not implement `Drop`.
	#[unsafe(super(NSObject))]
	#[thread_kind = MainThreadOnly]
	#[ivars = AppDelegateIvars]
	struct AppDelegate;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for AppDelegate {}

	// SAFETY: the method signatures match `NSApplicationDelegate`.
	unsafe impl NSApplicationDelegate for AppDelegate {
		// The first window opens as launching starts to finish, not once it
		// did: what AppKit does between the two (the launch's Apple events,
		// state restoration, registering with the Dock) overlaps the first
		// frame instead of preceding it.
		#[unsafe(method(applicationWillFinishLaunching:))]
		fn will_finish_launching(&self, _notification: &NSNotification) {
			crate::launch_mark("launching");
			let Some((options, app)) = self.ivars().pending.take() else {
				return;
			};
			open_window(self.mtm(), &options, app);
		}

		// The launch's open requests (queued meanwhile) reach the window.
		#[unsafe(method(applicationDidFinishLaunching:))]
		fn did_finish_launching(&self, _notification: &NSNotification) {
			crate::launch_mark("launched");
			app_events::flush(self.mtm());
			// Rendering the icon for the Dock takes tens of milliseconds:
			// after the launch, off the first frame's path.
			DispatchQueue::main().exec_async(|| {
				if let Some(mtm) = MainThreadMarker::new() {
					dock::install_app_icon(mtm);
				}
			});
		}

		#[unsafe(method(application:openURLs:))]
		fn application_open_urls(&self, _sender: &NSApplication, urls: &NSArray<NSURL>) {
			app_events::open_urls(self.mtm(), urls);
		}

		#[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
		fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
			true
		}

		#[unsafe(method_id(applicationDockMenu:))]
		fn application_dock_menu(&self, _sender: &NSApplication) -> Option<Retained<NSMenu>> {
			menu::dock_menu()
		}
	}
);

impl AppDelegate {
	/// Creates the delegate holding what `applicationWillFinishLaunching:`
	/// needs to open the window.
	fn new(mtm: MainThreadMarker, options: WindowOptions, app: Box<dyn App>) -> Retained<Self> {
		let this = Self::alloc(mtm)
			.set_ivars(AppDelegateIvars { pending: RefCell::new(Some((options, app))) });
		// SAFETY: `init` is NSObject's designated initializer.
		unsafe { msg_send![super(this), init] }
	}
}

define_class!(
	// SAFETY:
	// - NSObject has no subclassing requirements.
	// - `WindowDelegate` does not implement `Drop`.
	#[unsafe(super(NSObject))]
	#[thread_kind = MainThreadOnly]
	#[ivars = Retained<StencilView>]
	struct WindowDelegate;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for WindowDelegate {}

	// SAFETY: the method signatures match `NSWindowDelegate`.
	unsafe impl NSWindowDelegate for WindowDelegate {
		#[unsafe(method(windowDidResize:))]
		fn window_did_resize(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
		}

		#[unsafe(method(windowDidMove:))]
		fn window_did_move(&self, _notification: &NSNotification) {
			self.ivars().dispatch(Event::WindowMoved);
		}

		#[unsafe(method(windowDidChangeOcclusionState:))]
		fn window_did_change_occlusion_state(&self, _notification: &NSNotification) {
			// Frames are skipped while occluded (hidden windows included), so
			// a window coming into view needs a fresh one.
			let view = self.ivars();
			if view
				.window()
				.is_some_and(|window| window.occlusionState().contains(NSWindowOcclusionState::Visible))
			{
				view.request_frame();
			}
		}

		#[unsafe(method(windowDidBecomeKey:))]
		fn window_did_become_key(&self, _notification: &NSNotification) {
			self.ivars().install_menu();
			self.ivars().layout_traffic_lights();
			self.ivars().accessibility().set_view_focused(true);
			self.ivars().dispatch(Event::WindowFocus(true));
		}

		#[unsafe(method(windowDidResignKey:))]
		fn window_did_resign_key(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
			self.ivars().accessibility().set_view_focused(false);
			self.ivars().dispatch(Event::WindowFocus(false));
		}

		#[unsafe(method(windowDidBecomeMain:))]
		fn window_did_become_main(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
		}

		#[unsafe(method(windowDidResignMain:))]
		fn window_did_resign_main(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
		}

		#[unsafe(method(windowWillEnterFullScreen:))]
		fn window_will_enter_full_screen(&self, _notification: &NSNotification) {
			self.ivars().set_fullscreen(true);
		}

		#[unsafe(method(windowDidEnterFullScreen:))]
		fn window_did_enter_full_screen(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
		}

		#[unsafe(method(windowWillExitFullScreen:))]
		fn window_will_exit_full_screen(&self, _notification: &NSNotification) {
			self.ivars().set_fullscreen(false);
		}

		#[unsafe(method(windowDidExitFullScreen:))]
		fn window_did_exit_full_screen(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
		}

		/// The close button (or ⌘W's `performClose:`): the app may keep the
		/// window open by handling [`Event::CloseRequested`].
		#[unsafe(method(windowShouldClose:))]
		fn window_should_close(&self, _sender: &NSWindow) -> Bool {
			Bool::new(!self.ivars().dispatch(Event::CloseRequested))
		}

		#[unsafe(method(windowWillClose:))]
		fn window_will_close(&self, _notification: &NSNotification) {
			tracing::info!("window closed");
			self.ivars().detach();
			// Released once AppKit is done closing, never inside the
			// delegate's own callback.
			let delegate = std::ptr::from_ref(self).addr();
			DispatchQueue::main().exec_async(move || forget_window(delegate));
		}
	}
);

impl WindowDelegate {
	/// Creates the delegate forwarding window notifications to `view`.
	fn new(mtm: MainThreadMarker, view: Retained<StencilView>) -> Retained<Self> {
		let this = Self::alloc(mtm).set_ivars(view);
		// SAFETY: `init` is NSObject's designated initializer.
		unsafe { msg_send![super(this), init] }
	}
}

/// Drops the registry entry of the closed window whose delegate is at
/// `delegate`, detaching the delegate first.
fn forget_window(delegate: usize) {
	let closed = OPEN_WINDOWS.with(|open| {
		let mut open = open.borrow_mut();
		let index = open
			.iter()
			.position(|entry| std::ptr::from_ref(&*entry.delegate).addr() == delegate)?;
		Some(open.remove(index))
	});
	if let Some(closed) = closed {
		closed.window.setDelegate(None);
	}
}

/// Creates and configures a window, registers it, attaches the app and
/// shows the window (unless `options.visible` is off).
pub fn open_window(mtm: MainThreadMarker, options: &WindowOptions, app: Box<dyn App>) -> Window {
	let content = NSRect::new(NSPoint::ZERO, NSSize::new(options.size.width, options.size.height));
	let mut style = NSWindowStyleMask::Titled
		| NSWindowStyleMask::Closable
		| NSWindowStyleMask::Miniaturizable
		| NSWindowStyleMask::FullSizeContentView;
	if options.resizable {
		style |= NSWindowStyleMask::Resizable;
	}
	// SAFETY: the window is created on the main thread and kept alive by the
	// registry and handles; `releasedWhenClosed` is disabled right below.
	let window = unsafe {
		NSWindow::initWithContentRect_styleMask_backing_defer(
			NSWindow::alloc(mtm),
			content,
			style,
			NSBackingStoreType::Buffered,
			false,
		)
	};
	// SAFETY: ownership stays with `Retained`, so AppKit must not release the
	// window on close.
	unsafe { window.setReleasedWhenClosed(false) };
	window.setTitle(&NSString::from_str(&options.title));
	window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
	window.setTitlebarAppearsTransparent(true);
	if options.material.is_some() {
		window.setOpaque(false);
		window.setBackgroundColor(Some(&NSColor::clearColor()));
	} else {
		let [r, g, b, a] = options.background.0.map(f64::from);
		window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)));
	}
	if options.chrome == Chrome::None {
		show_traffic_lights(&window, false);
	}
	if options.level == Level::Floating {
		window.setLevel(NSFloatingWindowLevel);
	}
	window.setContentMinSize(NSSize::new(options.min_size.width, options.min_size.height));
	window.setTabbingMode(NSWindowTabbingMode::Disallowed);
	window.setAcceptsMouseMovedEvents(true);

	let view = StencilView::new(mtm, content, ViewConfig {
		titlebar_height:  Cell::new(options.titlebar_height),
		traffic_lights_x: options.traffic_lights_x,
		background:       options.background,
		chrome:           options.chrome,
		translucent:      options.material.is_some(),
	});
	let effect = options.material.map(|material| {
		let (container, effect) = vibrancy(mtm, content, material, &view);
		window.setContentView(Some(&container));
		effect
	});
	if effect.is_none() {
		window.setContentView(Some(&view));
	}
	window.makeFirstResponder(Some(&view));
	let layer = view
		.metal_layer()
		.expect("layer-backed StencilView must be backed by its CAMetalLayer");
	layer.setContentsScale(window.backingScaleFactor());

	let delegate = WindowDelegate::new(mtm, view.clone());
	window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

	if options.chrome != Chrome::None {
		view.layout_traffic_lights();
		view.observe_titlebar_frames(&titlebar_views(&window));
	}
	match options.position {
		Some(Point { x, y }) => {
			window.setFrameTopLeftPoint(NSPoint::new(x, primary_screen_height(mtm) - y));
		},
		None => window.center(),
	}

	OPEN_WINDOWS.with(|open| {
		open
			.borrow_mut()
			.push(OpenWindow { window: window.clone(), delegate });
	});
	let handle = Window::new(window.clone(), view.clone());
	tracing::info!(
		width = options.size.width,
		height = options.size.height,
		scale = window.backingScaleFactor(),
		"window created"
	);
	crate::launch_mark("window");
	view.attach(app, Host::new(window, view.clone(), layer, effect));
	if options.visible {
		handle.show(true);
	}
	handle
}

/// A container of `frame`, to become the window's content view, holding a
/// `material` vibrancy view behind `view` (both resized with it); returns
/// the container and the vibrancy view. Siblings rather than nested, so a
/// mask on the vibrancy view's layer ([`Host::set_material_clip`]) leaves
/// the `CAMetalLayer` alone.
fn vibrancy(
	mtm: MainThreadMarker,
	frame: NSRect,
	material: Material,
	view: &StencilView,
) -> (Retained<NSView>, Retained<NSVisualEffectView>) {
	let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
	container.setWantsLayer(true);
	let effect = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
	effect.setWantsLayer(true);
	effect.setMaterial(match material {
		Material::Sidebar => NSVisualEffectMaterial::Sidebar,
		Material::Hud => NSVisualEffectMaterial::HUDWindow,
	});
	effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
	effect.setState(NSVisualEffectState::Active);
	let fill =
		NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable;
	effect.setAutoresizingMask(fill);
	view.setAutoresizingMask(fill);
	container.addSubview(&effect);
	container.addSubview(view);
	(container, effect)
}

/// Height of the primary screen (the one holding the menu bar at launch,
/// whose bottom-left corner is the origin of AppKit's screen coordinates).
fn primary_screen_height(mtm: MainThreadMarker) -> f64 {
	NSScreen::screens(mtm)
		.firstObject()
		.map_or(0.0, |screen| screen.frame().size.height)
}

/// An AppKit screen rect (bottom-left origin, y up) in top-left screen
/// points (y down from the primary screen's top).
pub fn rect_from_screen(mtm: MainThreadMarker, rect: NSRect) -> Rect {
	Rect {
		x:      rect.origin.x,
		y:      primary_screen_height(mtm) - rect.origin.y - rect.size.height,
		width:  rect.size.width,
		height: rect.size.height,
	}
}

/// A top-left screen rect as an AppKit screen rect (bottom-left origin).
pub fn rect_to_screen(mtm: MainThreadMarker, rect: Rect) -> NSRect {
	NSRect::new(
		NSPoint::new(rect.x, primary_screen_height(mtm) - rect.y - rect.height),
		NSSize::new(rect.width, rect.height),
	)
}

/// Close, minimize and zoom buttons.
fn traffic_lights(window: &NSWindow) -> Option<[Retained<NSButton>; 3]> {
	Some([
		window.standardWindowButton(NSWindowButton::CloseButton)?,
		window.standardWindowButton(NSWindowButton::MiniaturizeButton)?,
		window.standardWindowButton(NSWindowButton::ZoomButton)?,
	])
}

/// Shows or hides the close, minimize and zoom buttons.
pub fn show_traffic_lights(window: &NSWindow, shown: bool) {
	for button in traffic_lights(window).into_iter().flatten() {
		if button.isHidden() == shown {
			button.setHidden(!shown);
		}
	}
}

/// The buttons, their `NSTitlebarView` and its `NSTitlebarContainerView`:
/// the views whose frames AppKit resets.
fn titlebar_views(window: &NSWindow) -> Vec<Retained<NSView>> {
	let Some(buttons) = traffic_lights(window) else {
		return Vec::new();
	};
	// SAFETY: reading the view hierarchy on the main thread.
	let titlebar = unsafe { buttons[0].superview() };
	// SAFETY: as above.
	let container = titlebar
		.as_ref()
		.and_then(|titlebar| unsafe { titlebar.superview() });
	let mut views: Vec<Retained<NSView>> = buttons
		.into_iter()
		.map(|button| button.into_super().into_super())
		.collect();
	views.extend(titlebar);
	views.extend(container);
	views
}

/// Places the traffic lights: the titlebar container becomes `height`
/// (rounded to whole points) tall at the top of the window, the buttons are
/// vertically centered in it and the close button's left edge sits at `x`,
/// keeping the native spacing (measured once into `metrics`). Skipped in
/// full screen, where AppKit owns the buttons.
pub fn layout_traffic_lights(
	window: &NSWindow,
	height: f64,
	x: f64,
	metrics: &Cell<Option<TrafficLightMetrics>>,
) {
	if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
		return;
	}
	let Some(buttons) = traffic_lights(window) else {
		return;
	};
	// SAFETY: reading the view hierarchy on the main thread.
	let Some(titlebar) = (unsafe { buttons[0].superview() }) else {
		return;
	};
	// SAFETY: as above.
	let Some(container) = (unsafe { titlebar.superview() }) else {
		return;
	};
	let stride = metrics
		.get()
		.unwrap_or_else(|| {
			// First layout: the buttons still sit at AppKit's positions.
			let measured = TrafficLightMetrics::measure(&buttons);
			metrics.set(Some(measured));
			measured
		})
		.stride;
	// A fractional height (a topbar scaled by the app's zoom) would put the
	// container, and the buttons in it, between pixels: AppKit resamples
	// them, blurry. Whole points sit on the pixel grid at every scale.
	let height = height.round();
	let window_height = window.frame().size.height;
	let mut frame = container.frame();
	if frame.size.height != height || frame.origin.y != window_height - height {
		frame.size.height = height;
		frame.origin.y = window_height - height;
		container.setFrame(frame);
	}
	for (index, button) in buttons.iter().enumerate() {
		let size = button.frame().size;
		let origin = NSPoint::new(x + index as f64 * stride, ((height - size.height) / 2.0).round());
		if button.frame().origin != origin {
			button.setFrameOrigin(origin);
		}
	}
}

/// The titlebar double-click action from System Settings
/// (`AppleActionOnDoubleClick`: Maximize/Fill → zoom, Minimize, None;
/// legacy `AppleMiniaturizeOnDoubleClick`).
pub fn titlebar_double_click(window: &NSWindow) {
	let defaults = NSUserDefaults::standardUserDefaults();
	let action = defaults
		.stringForKey(ns_string!("AppleActionOnDoubleClick"))
		.map(|action| action.to_string());
	match action.as_deref() {
		Some("Minimize") => window.miniaturize(None),
		Some("None") => {},
		Some(_) => window.zoom(None),
		None if defaults.boolForKey(ns_string!("AppleMiniaturizeOnDoubleClick")) => {
			window.miniaturize(None);
		},
		None => window.zoom(None),
	}
}
