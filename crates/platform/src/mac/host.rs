//! [`Host`]: the app's handle to its window, the window's layer and host
//! services; [`Window`]: a handle to any open window.

use std::{ffi::c_void, ptr::NonNull, sync::Arc};

use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{
	NSApplication, NSEventType, NSPasteboard, NSPasteboardTypeString, NSScreen, NSVisualEffectView,
	NSWindow, NSWindowOrderingMode,
};
use objc2_core_graphics::CGPath;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_quartz_core::{CACurrentMediaTime, CAMetalLayer, CAShapeLayer, CATransaction};

use super::{
	view::{Deferred, StencilView},
	window,
};
use crate::{App, Cursor, Rect, Size, WindowOptions};

/// Handle passed to every [`App`](crate::App) callback: the window, its
/// `CAMetalLayer`, and host services (frame scheduling, cursor, text input,
/// clipboard, tooltips, window actions, system settings).
///
/// Main-thread only (it is only ever handed out on the main thread).
pub struct Host {
	/// The application window.
	window: Retained<NSWindow>,
	/// The window's content view.
	view:   Retained<StencilView>,
	/// The view's backing layer.
	layer:  Retained<CAMetalLayer>,
	/// The vibrancy view behind the app's view, with a
	/// [`material`](WindowOptions::material).
	effect: Option<Retained<NSVisualEffectView>>,
	/// Mask of `effect`'s layer, created on the first
	/// [`set_material_clip`](Self::set_material_clip).
	clip:   Option<Retained<CAShapeLayer>>,
	/// The window's `hasShadow` from before the current material clip, while
	/// one is set.
	shadow: Option<bool>,
}

impl Host {
	/// Wraps the window, content view, its `CAMetalLayer` and the vibrancy
	/// view behind it, if any.
	pub(crate) const fn new(
		window: Retained<NSWindow>,
		view: Retained<StencilView>,
		layer: Retained<CAMetalLayer>,
		effect: Option<Retained<NSVisualEffectView>>,
	) -> Self {
		Self { window, view, layer, effect, clip: None, shadow: None }
	}

	/// The `CAMetalLayer*` backing the view, for
	/// `wgpu::SurfaceTargetUnsafe::CoreAnimationLayer`. Valid for the life of
	/// the process.
	pub fn metal_layer(&self) -> NonNull<c_void> {
		NonNull::from(&*self.layer).cast()
	}

	/// Current view size in points.
	pub fn size(&self) -> Size {
		let size = self.view.bounds().size;
		Size { width: size.width, height: size.height }
	}

	/// Backing scale factor (device pixels per point).
	pub fn scale(&self) -> f64 {
		self.window.backingScaleFactor()
	}

	/// Current time in seconds on the `CACurrentMediaTime` clock.
	pub fn now(&self) -> f64 {
		CACurrentMediaTime()
	}

	/// Requests a [`frame`](crate::App::frame) on the next display refresh.
	pub fn request_frame(&mut self) {
		self.view.request_frame();
	}

	/// Requests a frame after `seconds` (an earlier pending request wins).
	pub fn request_frame_after(&mut self, seconds: f64) {
		self.view.request_frame_after(seconds);
	}

	/// A handle other threads use to wake the app on the main thread
	/// ([`App::wake`](crate::App::wake)).
	pub fn proxy(&self) -> Proxy {
		Proxy { view: Arc::new(MainThreadBound::new(self.view.clone(), self.view.mtm())) }
	}

	/// Resizes the window so its content (the view) is `size` points; the
	/// view reports it through [`App::resized`](crate::App::resized) after the
	/// current callback returns.
	pub fn set_content_size(&mut self, size: Size) {
		self
			.window
			.setContentSize(NSSize::new(size.width, size.height));
	}

	/// Clips the window's vibrancy [`material`](WindowOptions::material) to
	/// `clip` (view points, top-left origin, and corner radius in points,
	/// clamped to half the shorter side), or removes the clip (`None`), so
	/// content growing like a droplet does not sit on a full-window frosted
	/// rectangle. The app's `CAMetalLayer` is unaffected (its transparent
	/// pixels already clip the content). No-op without a material.
	///
	/// Cheap enough to call every frame: it swaps the path of a `CAShapeLayer`
	/// mask, without implicit animations. The mask does not follow window
	/// resizes; set it again after one. While clipped the window has no shadow
	/// (AppKit would outline the full window, or lag the animated shape by a
	/// window-server round trip per frame); removing the clip restores it and
	/// recomputes it for the unclipped window.
	pub fn set_material_clip(&mut self, clip: Option<(Rect, f64)>) {
		let Some(effect) = &self.effect else {
			return;
		};
		let Some(layer) = effect.layer() else {
			return;
		};
		CATransaction::begin();
		CATransaction::setDisableActions(true);
		if let Some((rect, radius)) = clip {
			let mask = self.clip.get_or_insert_with(CAShapeLayer::new);
			mask.setFrame(layer.bounds());
			// Top-left view points → the vibrancy view's space (bottom-left,
			// same frame) → its layer's.
			let rect = NSRect::new(
				NSPoint::new(rect.x, rect.y),
				NSSize::new(rect.width.max(0.0), rect.height.max(0.0)),
			);
			let rect = effect.convertRectToLayer(effect.convertRect_fromView(rect, Some(&self.view)));
			let radius = radius.clamp(0.0, rect.size.width.min(rect.size.height) / 2.0);
			// SAFETY: a null transform is allowed; the radius fits the rect.
			let path = unsafe { CGPath::with_rounded_rect(rect, radius, radius, std::ptr::null()) };
			mask.setPath(Some(&path));
			if layer.mask().is_none() {
				// SAFETY: the mask is a standalone layer (no superlayer), owned by
				// `self.clip` and set on this one layer only.
				unsafe { layer.setMask(Some(mask)) };
			}
			if self.shadow.is_none() {
				self.shadow = Some(self.window.hasShadow());
				self.window.setHasShadow(false);
			}
		} else {
			// SAFETY: clearing the mask.
			unsafe { layer.setMask(None) };
			if let Some(shadow) = self.shadow.take() {
				self.window.setHasShadow(shadow);
				self.window.invalidateShadow();
			}
		}
		CATransaction::commit();
	}

	/// Whether the user is live-resizing the window.
	pub fn live_resizing(&self) -> bool {
		self.view.live_resizing()
	}

	/// Whether the window is entering or in full screen.
	pub fn is_fullscreen(&self) -> bool {
		self.view.is_fullscreen()
	}

	/// Width the topbar must reserve at its leading edge for the traffic
	/// lights: the configured close-button x plus the native button group
	/// width plus 12 pt, or 0 in full screen. Stable across resizes.
	pub fn traffic_lights_inset(&self) -> f64 {
		self.view.traffic_lights_inset()
	}

	/// Sets the mouse cursor shown over the view.
	pub fn set_cursor(&mut self, cursor: Cursor) {
		self.view.set_cursor(cursor);
	}

	/// Starts a native window drag. Only effective while handling
	/// [`Event::PointerDown`](crate::Event::PointerDown); runs after the
	/// callback returns.
	pub fn begin_window_drag(&mut self) {
		if let Some(event) = self.view.current_event()
			&& event.r#type() == NSEventType::LeftMouseDown
		{
			self.view.defer(Deferred::Drag(event));
		}
	}

	/// Performs the system titlebar double-click action (System Settings →
	/// Desktop & Dock: zoom, minimize, or nothing). Runs after the callback
	/// returns.
	pub fn titlebar_double_click(&mut self) {
		self.view.defer(Deferred::TitlebarDoubleClick);
	}

	/// Focuses (`Some`, caret rect in view points) or blurs (`None`) native
	/// text input. While focused, unconsumed key-downs go through the input
	/// system and arrive as [`Event::Text`](crate::Event::Text),
	/// [`Event::Preedit`](crate::Event::Preedit) and
	/// [`Event::Command`](crate::Event::Command); the caret rect places the
	/// IME candidate window.
	pub fn set_text_input(&mut self, caret: Option<Rect>) {
		self.view.set_text_input(caret);
	}

	/// Plain text on the general pasteboard.
	pub fn clipboard_text(&self) -> Option<String> {
		// SAFETY: immutable AppKit pasteboard-type constant.
		let kind = unsafe { NSPasteboardTypeString };
		NSPasteboard::generalPasteboard()
			.stringForType(kind)
			.map(|text| text.to_string())
	}

	/// Replaces the general pasteboard's contents with plain text.
	pub fn set_clipboard_text(&mut self, text: &str) {
		let pasteboard = NSPasteboard::generalPasteboard();
		pasteboard.clearContents();
		// SAFETY: immutable AppKit pasteboard-type constant.
		let kind = unsafe { NSPasteboardTypeString };
		pasteboard.setString_forType(&NSString::from_str(text), kind);
	}

	/// Sets (`Some`) or clears (`None`) the native tooltip shown after the
	/// pointer rests over the view, like Chrome's `title` tooltips.
	pub fn set_tooltip(&mut self, text: Option<&str>) {
		self.view.set_tooltip(text);
	}

	/// The Reduce Motion accessibility setting.
	pub fn reduce_motion(&self) -> bool {
		self.view.reduce_motion()
	}

	/// Whether the effective appearance is dark.
	pub fn dark_appearance(&self) -> bool {
		self.view.dark_appearance()
	}

	/// Terminates the application after the current callback returns.
	pub fn quit(&mut self) {
		self.view.defer(Deferred::Quit);
	}

	/// A handle to this callback's window.
	pub fn window(&self) -> Window {
		Window::new(self.window.clone(), self.view.clone())
	}

	/// Opens another window driven by its own `app`, exactly like the first
	/// one: `app` receives [`attached`](crate::App::attached) and its first
	/// [`resized`](crate::App::resized) + [`frame`](crate::App::frame)
	/// synchronously, before this returns, then its own frames, events and
	/// wakes. The window stays open (and `app` alive) until it closes.
	pub fn open_window(&mut self, options: WindowOptions, app: impl App) -> Window {
		window::open_window(self.view.mtm(), &options, Box::new(app))
	}
}

/// A handle to an open window, from [`Host::window`] or
/// [`Host::open_window`]. Main-thread only.
///
/// Frame changes and showing a window may run that window's app callbacks
/// ([`resized`](crate::App::resized) + [`frame`](crate::App::frame),
/// [`event`](crate::App::event)) synchronously, nested in the caller's
/// callback when it targets another window; for the caller's own window they
/// run after the current callback returns. Using a handle after its window
/// closed is harmless.
#[derive(Clone)]
pub struct Window {
	/// The window.
	window: Retained<NSWindow>,
	/// Its content view (the app's view).
	view:   Retained<StencilView>,
}

impl Window {
	/// Wraps a window and its app's view.
	pub(crate) const fn new(window: Retained<NSWindow>, view: Retained<StencilView>) -> Self {
		Self { window, view }
	}

	/// Shows the window. `activate` orders it front as the key window and
	/// activates the app; otherwise it is ordered front without becoming key
	/// or activating the app (Electron `showInactive`).
	pub fn show(&self, activate: bool) {
		if activate {
			self.window.makeKeyAndOrderFront(None);
			#[allow(deprecated, reason = "`activate` does not focus unbundled (cargo run) apps")]
			NSApplication::sharedApplication(self.window.mtm()).activateIgnoringOtherApps(true);
		} else {
			self.window.orderFrontRegardless();
		}
	}

	/// Shows the window as a child of `parent` without making it key
	/// (Electron's `parent` + `showInactive`): it stays ordered directly
	/// above `parent` and moves with it, in lockstep, while `parent` is
	/// dragged. [`hide`](Self::hide) detaches it again.
	pub fn show_attached(&self, parent: &Self) {
		if self.window.parentWindow().as_deref() != Some(&*parent.window) {
			// SAFETY: both windows are open and main-thread owned; AppKit keeps
			// the child in the parent's `childWindows` until it is removed in
			// `hide` or either window closes.
			unsafe {
				parent
					.window
					.addChildWindow_ordered(&self.window, NSWindowOrderingMode::Above);
			}
		}
		self.window.orderFrontRegardless();
	}

	/// Hides the window (orders it out; it stays open), detaching it from its
	/// parent window first so the parent does not bring it back.
	pub fn hide(&self) {
		if let Some(parent) = self.window.parentWindow() {
			parent.removeChildWindow(&self.window);
		}
		self.window.orderOut(None);
	}

	/// Whether the window is on screen.
	pub fn is_visible(&self) -> bool {
		self.window.isVisible()
	}

	/// The window frame in screen points, top-left origin (the space of
	/// [`WindowOptions::position`]).
	pub fn frame(&self) -> Rect {
		window::rect_from_screen(self.window.mtm(), self.window.frame())
	}

	/// Moves and resizes the window frame (screen points, top-left origin).
	pub fn set_frame(&self, frame: Rect) {
		let frame = window::rect_to_screen(self.window.mtm(), frame);
		self.window.setFrame_display(frame, true);
	}

	/// The usable area (without menu bar and Dock) of the screen the window
	/// is on, or of the main screen when it is off screen; screen points,
	/// top-left origin.
	pub fn work_area(&self) -> Rect {
		let mtm = self.window.mtm();
		self
			.window
			.screen()
			.or_else(|| NSScreen::mainScreen(mtm))
			.map_or_else(Rect::default, |screen| window::rect_from_screen(mtm, screen.visibleFrame()))
	}

	/// Schedules a [`frame`](crate::App::frame) of this window's app on the
	/// next display refresh.
	pub fn request_frame(&self) {
		self.view.request_frame();
	}

	/// A handle other threads use to wake this window's app.
	pub fn proxy(&self) -> Proxy {
		Proxy { view: Arc::new(MainThreadBound::new(self.view.clone(), self.view.mtm())) }
	}
}

impl std::fmt::Debug for Window {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Window")
			.field("frame", &self.frame())
			.finish()
	}
}

/// Wakes the app on the main thread from any thread: each
/// [`wake`](Self::wake) schedules one [`App::wake`](crate::App::wake) on the
/// main dispatch queue (serviced by the main run loop in every mode).
#[derive(Clone)]
pub struct Proxy {
	/// The content view, only touched on the main thread.
	view: Arc<MainThreadBound<Retained<StencilView>>>,
}

impl Proxy {
	/// Schedules [`App::wake`](crate::App::wake) on the main thread.
	pub fn wake(&self) {
		let view = Arc::clone(&self.view);
		DispatchQueue::main().exec_async(move || {
			if let Some(mtm) = MainThreadMarker::new() {
				view.get(mtm).wake();
			}
		});
	}
}

impl std::fmt::Debug for Proxy {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.write_str("Proxy")
	}
}
