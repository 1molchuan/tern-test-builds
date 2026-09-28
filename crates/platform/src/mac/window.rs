//! Application and window setup: `NSApplication` + delegate, the minimal
//! main menu, the `NSWindow`s + delegates (kept in a main-thread registry
//! until they close), and the traffic-light placement that integrates the
//! native window buttons into the app's topbar.

use std::{
	cell::{Cell, RefCell},
	mem::ManuallyDrop,
};

use dispatch2::DispatchQueue;
use objc2::{
	DefinedClass, MainThreadOnly, define_class, msg_send,
	rc::Retained,
	runtime::{ProtocolObject, Sel},
	sel,
};
use objc2_app_kit::{
	NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSAutoresizingMaskOptions,
	NSBackingStoreType, NSButton, NSColor, NSEventModifierFlags, NSFloatingWindowLevel, NSMenu,
	NSMenuItem, NSScreen, NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial,
	NSVisualEffectState, NSVisualEffectView, NSWindow, NSWindowButton, NSWindowDelegate,
	NSWindowOcclusionState, NSWindowStyleMask, NSWindowTabbingMode, NSWindowTitleVisibility,
};
use objc2_foundation::{
	MainThreadMarker, NSNotification, NSObject, NSObjectProtocol, NSPoint, NSProcessInfo, NSRect,
	NSSize, NSString, NSUserDefaults, ns_string,
};

use super::{
	host::{Host, Window},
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
	let ns_app = NSApplication::sharedApplication(mtm);
	ns_app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
	NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
	install_menu(mtm, &ns_app);
	let delegate = AppDelegate::new(mtm, options, app);
	ns_app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
	ns_app.run();
	drop(delegate);
	std::process::exit(0)
}

/// Instance variables of [`AppDelegate`].
struct AppDelegateIvars {
	/// First window's options and app, consumed when launching finishes.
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
		#[unsafe(method(applicationDidFinishLaunching:))]
		fn did_finish_launching(&self, _notification: &NSNotification) {
			let Some((options, app)) = self.ivars().pending.take() else {
				return;
			};
			open_window(self.mtm(), &options, app);
		}

		#[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
		fn should_terminate_after_last_window_closed(&self, _sender: &NSApplication) -> bool {
			true
		}
	}
);

impl AppDelegate {
	/// Creates the delegate holding what `applicationDidFinishLaunching:`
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
			self.ivars().layout_traffic_lights();
			self.ivars().dispatch(Event::WindowFocus(true));
		}

		#[unsafe(method(windowDidResignKey:))]
		fn window_did_resign_key(&self, _notification: &NSNotification) {
			self.ivars().layout_traffic_lights();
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

		#[unsafe(method(windowWillClose:))]
		fn window_will_close(&self, _notification: &NSNotification) {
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
		let [r, g, b, a] = options.background;
		window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)));
	}
	if options.chrome == Chrome::None {
		for button in traffic_lights(&window).into_iter().flatten() {
			button.setHidden(true);
		}
	}
	if options.level == Level::Floating {
		window.setLevel(NSFloatingWindowLevel);
	}
	window.setContentMinSize(NSSize::new(options.min_size.width, options.min_size.height));
	window.setTabbingMode(NSWindowTabbingMode::Disallowed);
	window.setAcceptsMouseMovedEvents(true);

	let view = StencilView::new(mtm, content, ViewConfig {
		titlebar_height:  options.titlebar_height,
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

	if options.chrome == Chrome::Integrated {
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

/// Builds the menu bar: app (Quit), Edit, View (full screen), Window.
fn install_menu(mtm: MainThreadMarker, app: &NSApplication) {
	let bar = NSMenu::new(mtm);
	let name = NSProcessInfo::processInfo().processName().to_string();
	submenu(mtm, &bar, &name, &[menu_item(
		mtm,
		&format!("Quit {name}"),
		Some(sel!(terminate:)),
		"q",
	)]);
	submenu(mtm, &bar, "Edit", &[
		menu_item(mtm, "Undo", Some(sel!(undo:)), "z"),
		menu_item(mtm, "Redo", Some(sel!(redo:)), "Z"),
		NSMenuItem::separatorItem(mtm),
		menu_item(mtm, "Cut", Some(sel!(cut:)), "x"),
		menu_item(mtm, "Copy", Some(sel!(copy:)), "c"),
		menu_item(mtm, "Paste", Some(sel!(paste:)), "v"),
		menu_item(mtm, "Select All", Some(sel!(selectAll:)), "a"),
	]);
	let fullscreen = menu_item(mtm, "Enter Full Screen", Some(sel!(toggleFullScreen:)), "f");
	fullscreen
		.setKeyEquivalentModifierMask(NSEventModifierFlags::Control | NSEventModifierFlags::Command);
	submenu(mtm, &bar, "View", &[fullscreen]);
	let window_menu = submenu(mtm, &bar, "Window", &[
		menu_item(mtm, "Minimize", Some(sel!(performMiniaturize:)), "m"),
		menu_item(mtm, "Zoom", Some(sel!(performZoom:)), ""),
		NSMenuItem::separatorItem(mtm),
		menu_item(mtm, "Close", Some(sel!(performClose:)), "w"),
	]);
	app.setMainMenu(Some(&bar));
	app.setWindowsMenu(Some(&window_menu));
}

/// A menu item sending `action` (nil target: first responder chain).
fn menu_item(
	mtm: MainThreadMarker,
	title: &str,
	action: Option<Sel>,
	key: &str,
) -> Retained<NSMenuItem> {
	// SAFETY: every action is a standard `- (void)action:(id)sender` method.
	unsafe {
		NSMenuItem::initWithTitle_action_keyEquivalent(
			NSMenuItem::alloc(mtm),
			&NSString::from_str(title),
			action,
			&NSString::from_str(key),
		)
	}
}

/// Appends a titled submenu with `items` to `bar` and returns it.
fn submenu(
	mtm: MainThreadMarker,
	bar: &NSMenu,
	title: &str,
	items: &[Retained<NSMenuItem>],
) -> Retained<NSMenu> {
	let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
	for item in items {
		menu.addItem(item);
	}
	let root = menu_item(mtm, title, None, "");
	root.setSubmenu(Some(&menu));
	bar.addItem(&root);
	menu
}

/// Close, minimize and zoom buttons.
fn traffic_lights(window: &NSWindow) -> Option<[Retained<NSButton>; 3]> {
	Some([
		window.standardWindowButton(NSWindowButton::CloseButton)?,
		window.standardWindowButton(NSWindowButton::MiniaturizeButton)?,
		window.standardWindowButton(NSWindowButton::ZoomButton)?,
	])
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

/// Places the traffic lights: the titlebar container becomes `height` tall
/// at the top of the window, the buttons are vertically centered in it and
/// the close button's left edge sits at `x`, keeping the native spacing
/// (measured once into `metrics`). Skipped in full screen, where AppKit owns
/// the buttons.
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
