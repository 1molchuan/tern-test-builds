//! Web views drawn by WPE WebKit ([`crate::webengine`]) instead of
//! `WebView2`: the engine installed for the user (`~/.o2/lib/abkit`), the
//! same on every desktop host. An app uses it for all its web views when it
//! is installed, or when started with `STENCIL_WEBKIT=wpe` ([`enabled`]; any
//! other value keeps `WebView2`); the calls are
//! [`super::webview::WebViews`]' own.
//!
//! A page renders offscreen in its web process and hands each frame over as
//! shared memory. Its page window (`StencilWebPage`) paints the frames and
//! takes the page's input: the mouse and the wheel while the pointer is
//! over it, the keyboard while it has the focus. It is the child of a
//! container of the kind a `WebView2` controller gets ([`frame_window`]),
//! which carries the look the same way ([`arrange`]): stacking, the clip,
//! rounded corners and holes as a region; a transformed or translucent page
//! hides.
//!
//! Keys: a key goes to the page as a WPE key event (the US position of the
//! key and the keysym of what it types). Chords with Ctrl or Alt and the
//! function keys go through the window's own key handling first, as for
//! `WebView2`. The engine's clipboard is not the system's, so its clipboard
//! chords ([`keys::clipboard_chord`]) carry the system clipboard to and
//! from it. Pages get no input method composition (committed text only, as
//! typed keys).
//!
//! The engine's GLib main context runs on the windows' thread without a
//! loop of its own ([`Pump`]): a helper thread waits on its handles and
//! timer and posts to a message-only window, whose procedure dispatches
//! what became ready.

use std::{
	cell::{Cell, RefCell},
	rc::{Rc, Weak},
	sync::{LazyLock, OnceLock},
	thread::{self, Thread},
	time::Duration,
};

use stencil_thread::{Builder, Qos};
use windows::core::{PCWSTR, w};
use windows_sys::Win32::{
	Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
	Graphics::{
		Dwm::DwmFlush,
		Gdi::{
			BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, COLORONCOLOR, DIB_RGB_COLORS, EndPaint,
			InvalidateRect, PAINTSTRUCT, SRCCOPY, ScreenToClient, SetStretchBltMode, StretchDIBits,
		},
	},
	System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount64},
	UI::{
		Controls::WM_MOUSELEAVE,
		HiDpi::GetDpiForSystem,
		Input::KeyboardAndMouse::{
			EnableWindow, GetDoubleClickTime, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE,
			TRACKMOUSEEVENT, TrackMouseEvent, VK_F1, VK_F24,
		},
		WindowsAndMessaging::{
			CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
			GetMessageTime, GetSystemMetrics, GetWindowLongPtrW, HWND_MESSAGE, HWND_TOP, IDC_ARROW,
			LoadCursorW, MSG, PostMessageW, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE,
			SW_SHOWNA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW,
			SetWindowPos, ShowWindow, WM_APP, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS,
			WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
			WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETFOCUS,
			WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WNDCLASSW, WS_CHILD,
			WS_CLIPCHILDREN, WS_VISIBLE,
		},
	},
};

use super::{
	clipboard, clock,
	input::{self, KeyMessage},
	webview::{arrange, frame_window, holds_focus, report},
	window::Shared,
};
#[cfg(feature = "webview-drive")]
use crate::webengine::{Clipboard, drive};
use crate::{
	ClipboardData, EditCommand, PointerButton, Rect64, WebInspector, WebNav, WebProxy, WebStore,
	WebViewEvent, WebViewId, WebViewLook, WebViewSnapshot,
	webengine::{
		Effects, Web,
		engine::{self, Buttons, Caps, Clock, Engine, Format, Frame, Input, Shm, Sink, Tick},
		glib::Glib,
		keys,
		pump::Pump,
	},
};
#[cfg(feature = "webview-drive")]
use crate::{WebAnswer, WebCall};

/// How long (ms) a still waits for a frame from an engine that presents
/// into the page window itself.
const STILL_PATIENCE: u32 = 1000;

/// The page windows' class.
const PAGE_CLASS: PCWSTR = w!("StencilWebPage");
/// The pump window's class.
const PUMP_CLASS: PCWSTR = w!("StencilWebPump");
/// Posted to the pump window when the engine's main context may have work.
const WM_PUMP: u32 = WM_APP;
/// How far apart (pixels) two presses still count as one multi-click.
const CLICK_SLOP: i32 = 4;

/// Whether this process draws its web views with WPE WebKit rather than
/// `WebView2`: as `STENCIL_WEBKIT` said when it started (`wpe`; any other
/// value `WebView2`), else when WPE WebKit is installed.
pub fn enabled() -> bool {
	static ENABLED: LazyLock<bool> = LazyLock::new(|| match std::env::var_os("STENCIL_WEBKIT") {
		Some(engine) => engine == "wpe",
		None => crate::webengine::wpe::is_installed(),
	});
	*ENABLED
}

/// Seconds on the clock of window messages' times (since the system
/// started).
pub fn now() -> f64 {
	// SAFETY: a plain query.
	unsafe { GetTickCount64() as f64 / 1000.0 }
}

// ---------------------------------------------------------------- GLib

/// Runs `glib`'s main context from this thread's message loop, from the
/// first call on.
fn pump(glib: &'static Glib) {
	thread_local! {
		/// The pump window exists.
		static STARTED: Cell<bool> = const { Cell::new(false) };
	}
	if STARTED.replace(true) {
		return;
	}
	// SAFETY: registering a plain class once, then creating a message-only
	// window of this thread.
	let window = unsafe {
		let instance = GetModuleHandleW(std::ptr::null());
		let class = WNDCLASSW {
			lpfnWndProc: Some(pump_proc),
			hInstance: instance,
			lpszClassName: PUMP_CLASS.0,
			..std::mem::zeroed()
		};
		RegisterClassW(&raw const class);
		CreateWindowExW(
			0,
			PUMP_CLASS.0,
			std::ptr::null(),
			0,
			0,
			0,
			0,
			0,
			HWND_MESSAGE,
			std::ptr::null_mut(),
			instance,
			std::ptr::null(),
		)
	};
	if window.is_null() {
		tracing::error!(
			error = %std::io::Error::last_os_error(),
			"cannot create the web engine's pump window: its pages stall"
		);
		return;
	}
	let window = window.expose_provenance();
	Pump::start(glib, move || {
		// SAFETY: posting to a window of the main thread; once it is gone the
		// call fails harmlessly.
		unsafe { PostMessageW(std::ptr::with_exposed_provenance_mut(window), WM_PUMP, 0, 0) };
	});
}

/// The pump window's procedure: [`WM_PUMP`] dispatches the main context.
unsafe extern "system" fn pump_proc(
	hwnd: HWND,
	msg: u32,
	wparam: WPARAM,
	lparam: LPARAM,
) -> LRESULT {
	if msg == WM_PUMP {
		Pump::ready();
		return 0;
	}
	// SAFETY: the default handling of this window's own message.
	unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// --------------------------------------------------------------- clock

/// The tick the pages' clock thread fires after each composition; `None`
/// while the engine observes no refreshes (the thread parks).
static TICK: parking_lot::Mutex<Option<Tick>> = parking_lot::Mutex::new(None);

/// The pages' clock thread, once the engine first observed the display.
static VSYNC: OnceLock<Thread> = OnceLock::new();

/// The primary display and its compositions as the pages' clock, so pages
/// animate and composite at the display's rate and phase.
fn display_clock() -> Clock {
	// SAFETY: plain getters of the primary display's size and the system DPI.
	let (width, height, dpi) =
		unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN), GetDpiForSystem()) };
	let scale = f64::from(dpi.max(96)) / 96.0;
	Clock {
		size: ((f64::from(width) / scale) as i32, (f64::from(height) / scale) as i32),
		scale,
		hz: 1.0 / clock::refresh_period(),
		run,
	}
}

/// Starts ([`Tick`]) or stops the clock thread's ticks; the engine calls
/// from any thread.
fn run(tick: Option<Tick>) {
	*TICK.lock() = tick;
	if tick.is_some() {
		VSYNC
			.get_or_init(|| {
				Builder::new("stencil-web-vsync", Qos::Interactive)
					.spawn(vsync)
					.expect("spawning the pages' clock thread")
					.thread()
					.clone()
			})
			.unpark();
	}
}

/// The clock thread: while there is a tick, waits for the next composition
/// (`DwmFlush`) and fires it; parks otherwise. A wait that returns early
/// (composition idle, or no DWM) is padded to a full refresh, so pages never
/// run faster than the display.
fn vsync() {
	let mut period = clock::refresh_period();
	loop {
		let Some(tick) = *TICK.lock() else {
			thread::park();
			// The display mode may have changed meanwhile.
			period = clock::refresh_period();
			continue;
		};
		let start = clock::now();
		// SAFETY: no arguments; blocks until the next composition.
		let flushed = unsafe { DwmFlush() } >= 0;
		let elapsed = clock::now() - start;
		if !flushed || elapsed < period / 4.0 {
			thread::sleep(Duration::from_secs_f64((period - elapsed).max(0.0)));
		}
		tick.fire();
	}
}

// ----------------------------------------------------------- presenter

/// A frame as its page window paints it: rows of 32-bit pixels, blue first.
struct Bitmap {
	/// Width in pixels.
	width:  u32,
	/// Height in pixels.
	height: u32,
	/// Whether the fourth byte is alpha.
	format: Format,
	/// `width * height * 4` bytes, top row first.
	pixels: Vec<u8>,
}

/// Where a page shows: its frames painted by its page window.
pub struct Presenter {
	/// The page window.
	window: HWND,
	/// What the window paints.
	state:  Rc<PageState>,
	/// The page's rectangle (view points).
	page:   Rect64,
	/// Frames are read instead of shown until one of this aspect (width
	/// over height) comes ([`grab`](Self::grab)).
	grab:   Option<f64>,
	/// Has the engine present into the window itself (`true`) or hand its
	/// frames over (`false`); `None` before the page exists, and with an
	/// engine that only hands frames over.
	direct: Option<Box<dyn Fn(bool)>>,
}

impl Presenter {
	/// The page's rectangle (view points).
	pub const fn page(&self) -> Rect64 {
		self.page
	}

	/// Reads the page's next frames instead of showing them (the one shown
	/// stays) until one of `aspect` (width over height, within 2 px) comes,
	/// which goes out as [`Effects::grabbed`]; `None` shows frames again.
	/// An engine that presents into the window itself hands its frames over
	/// meanwhile.
	pub fn grab(&mut self, aspect: Option<f64>) {
		self.grab = aspect;
		if let Some(direct) = &self.direct {
			direct(aspect.is_none());
		}
	}

	/// Whether the engine presents the page into the window itself, so the
	/// presenter sees a frame only while it grabs.
	pub const fn direct(&self) -> bool {
		self.direct.is_some()
	}

	/// Shows a new frame of the page (or reads it, [`grab`](Self::grab)).
	/// The page may draw its next at once: the engine paces itself.
	pub fn frame(&mut self, frame: Frame<'_>) -> Effects {
		let _span = tracing::trace_span!("web_present").entered();
		let done = Effects { frame_done: true, ..Effects::default() };
		let Frame::Shm(shm) = frame else {
			// No GPU buffers were offered, so the engine sends none.
			return done;
		};
		if let Some(aspect) = self.grab {
			let fits = (f64::from(shm.width) - aspect * f64::from(shm.height)).abs() <= 2.0;
			return Effects { grabbed: fits.then(|| shm.still()), ..done };
		}
		let row = shm.width as usize * 4;
		let mut shown = self.state.frame.borrow_mut();
		let mut pixels = shown.take().map_or_default(|bitmap| bitmap.pixels);
		pixels.clear();
		for line in shm
			.data
			.chunks(shm.stride as usize)
			.take(shm.height as usize)
		{
			let Some(line) = line.get(..row) else {
				return done;
			};
			pixels.extend_from_slice(line);
		}
		*shown = Some(Bitmap { width: shm.width, height: shm.height, format: shm.format, pixels });
		drop(shown);
		// SAFETY: this thread's own child window; it repaints from the frame
		// just kept.
		unsafe { InvalidateRect(self.window, std::ptr::null(), 0) };
		done
	}

	/// A still of the frame shown; `None` before the first.
	pub fn snapshot(&self) -> Option<WebViewSnapshot> {
		let shown = self.state.frame.borrow();
		let bitmap = shown.as_ref()?;
		let shm = Shm {
			width:  bitmap.width,
			height: bitmap.height,
			stride: bitmap.width * 4,
			format: bitmap.format,
			data:   &bitmap.pixels,
		};
		Some(shm.still())
	}
}

// ---------------------------------------------------------------- page

/// The last press over a page, for click counts.
#[derive(Clone, Copy, Default)]
struct Press {
	/// The button, as its bit.
	bit:   Buttons,
	/// The press's message time (ms).
	time:  i32,
	/// Where, in the page window's pixels.
	x:     i32,
	/// See `x`.
	y:     i32,
	/// Which click of a row it was.
	count: u32,
}

/// What a page window works with: kept alive by the window (its user data)
/// and by its page's [`Presenter`].
struct PageState {
	/// The app's window.
	shared:  Weak<Shared>,
	/// The id the app knows the web view by.
	id:      WebViewId,
	/// The web view it shows (set once it exists).
	web:     RefCell<Weak<Web>>,
	/// Mouse buttons held over the page.
	buttons: Cell<Buttons>,
	/// The pointer is over the page, and its leaving is tracked.
	hovered: Cell<bool>,
	/// The last press.
	press:   Cell<Press>,
	/// The frame shown.
	frame:   RefCell<Option<Bitmap>>,
}

/// A hidden-until-placed page window in container `frame`, painting and
/// feeding `state`'s page.
fn page_window(frame: HWND, state: &Rc<PageState>) -> HWND {
	thread_local! {
		/// The page class is registered on this thread.
		static REGISTERED: Cell<bool> = const { Cell::new(false) };
	}
	// SAFETY: registering a class once per thread, then creating a child of
	// this thread's container and giving it a reference to its state, which
	// `WM_NCDESTROY` drops.
	unsafe {
		let instance = GetModuleHandleW(std::ptr::null());
		if !REGISTERED.replace(true) {
			let class = WNDCLASSW {
				lpfnWndProc: Some(page_proc),
				hInstance: instance,
				hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
				lpszClassName: PAGE_CLASS.0,
				..std::mem::zeroed()
			};
			RegisterClassW(&raw const class);
		}
		let window = CreateWindowExW(
			0,
			PAGE_CLASS.0,
			std::ptr::null(),
			// The engine's web process presents into a child of its own in
			// here, which the window's own painting leaves alone.
			WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
			0,
			0,
			0,
			0,
			frame,
			std::ptr::null_mut(),
			instance,
			std::ptr::null(),
		);
		if window.is_null() {
			tracing::warn!(
				error = %std::io::Error::last_os_error(),
				"cannot create the web view's page window"
			);
		} else {
			SetWindowLongPtrW(window, GWLP_USERDATA, Rc::into_raw(Rc::clone(state)) as isize);
		}
		window
	}
}

/// The page windows' procedure.
unsafe extern "system" fn page_proc(
	hwnd: HWND,
	msg: u32,
	wparam: WPARAM,
	lparam: LPARAM,
) -> LRESULT {
	// SAFETY: the user data is null or the state reference `page_window`
	// stored, which lives until `WM_NCDESTROY` takes it back here.
	unsafe {
		let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const PageState;
		if state.is_null() {
			return DefWindowProcW(hwnd, msg, wparam, lparam);
		}
		if msg == WM_NCDESTROY {
			SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
			drop(Rc::from_raw(state));
			return DefWindowProcW(hwnd, msg, wparam, lparam);
		}
		// A reference of its own: a handler may destroy the window.
		Rc::increment_strong_count(state);
		let state = Rc::from_raw(state);
		state
			.message(hwnd, msg, wparam, lparam)
			.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wparam, lparam))
	}
}

/// The bit of `button` in [`Buttons`].
const fn bit(button: PointerButton) -> Buttons {
	match button {
		PointerButton::Primary => 1,
		PointerButton::Secondary => 2,
		PointerButton::Auxiliary => 4,
		PointerButton::Back => 8,
		PointerButton::Forward => 16,
	}
}

impl PageState {
	/// The web view it shows, while it exists.
	fn web(&self) -> Option<Rc<Web>> {
		self.web.borrow().upgrade()
	}

	/// Handles a message of page window `hwnd`; `None` leaves it to the
	/// default procedure.
	fn message(&self, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
		match msg {
			// Every pixel is a frame's.
			WM_ERASEBKGND => Some(1),
			WM_PAINT => {
				self.paint(hwnd);
				Some(0)
			},
			WM_MOUSEMOVE => {
				self.motion(hwnd, lparam);
				Some(0)
			},
			WM_MOUSELEAVE => {
				self.hovered.set(false);
				if self.buttons.get() == 0
					&& let Some(web) = self.web()
				{
					web.with_page(|page| page.input(&Input::Leave));
				}
				Some(0)
			},
			WM_LBUTTONDOWN | WM_LBUTTONUP => {
				self.button(hwnd, PointerButton::Primary, msg == WM_LBUTTONDOWN, lparam);
				Some(0)
			},
			WM_RBUTTONDOWN | WM_RBUTTONUP => {
				self.button(hwnd, PointerButton::Secondary, msg == WM_RBUTTONDOWN, lparam);
				Some(0)
			},
			WM_MBUTTONDOWN | WM_MBUTTONUP => {
				self.button(hwnd, PointerButton::Auxiliary, msg == WM_MBUTTONDOWN, lparam);
				Some(0)
			},
			WM_XBUTTONDOWN | WM_XBUTTONUP => {
				// The high word names the side button: 1 back, 2 forward.
				let button = if (wparam >> 16) & 0xffff == 1 {
					PointerButton::Back
				} else {
					PointerButton::Forward
				};
				self.button(hwnd, button, msg == WM_XBUTTONDOWN, lparam);
				Some(1)
			},
			WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
				self.wheel(hwnd, msg == WM_MOUSEHWHEEL, wparam, lparam);
				Some(0)
			},
			WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => self.key(msg, wparam, lparam),
			WM_SETFOCUS | WM_KILLFOCUS => {
				let focused = msg == WM_SETFOCUS;
				if let Some(web) = self.web() {
					web.set_focused(focused);
				}
				report(&self.shared, self.id, WebViewEvent::Focus(focused));
				Some(0)
			},
			_ => None,
		}
	}

	/// Paints the frame shown over the whole window (stretched while the
	/// page catches up with a new size).
	fn paint(&self, hwnd: HWND) {
		// SAFETY: painting this thread's own window between `BeginPaint` and
		// `EndPaint`, from a bitmap of the dimensions its header states.
		unsafe {
			let mut paint: PAINTSTRUCT = std::mem::zeroed();
			let dc = BeginPaint(hwnd, &mut paint);
			if let Some(bitmap) = self.frame.borrow().as_ref() {
				let mut client: RECT = std::mem::zeroed();
				GetClientRect(hwnd, &mut client);
				let mut info: BITMAPINFO = std::mem::zeroed();
				info.bmiHeader = BITMAPINFOHEADER {
					biSize: size_of::<BITMAPINFOHEADER>() as u32,
					biWidth: bitmap.width as i32,
					// Negative: the top row comes first.
					biHeight: -(bitmap.height as i32),
					biPlanes: 1,
					biBitCount: 32,
					biCompression: BI_RGB,
					..std::mem::zeroed()
				};
				SetStretchBltMode(dc, COLORONCOLOR);
				StretchDIBits(
					dc,
					0,
					0,
					client.right,
					client.bottom,
					0,
					0,
					bitmap.width as i32,
					bitmap.height as i32,
					bitmap.pixels.as_ptr().cast(),
					&raw const info,
					DIB_RGB_COLORS,
					SRCCOPY,
				);
			}
			EndPaint(hwnd, &raw const paint);
		}
	}

	/// Pixel `(x, y)` of page window `hwnd` in device px of `web`'s frames.
	fn at(hwnd: HWND, web: &Web, (x, y): (i32, i32)) -> (f64, f64) {
		// SAFETY: plain data, filled by the query of this thread's window.
		let client = unsafe {
			let mut client: RECT = std::mem::zeroed();
			GetClientRect(hwnd, &mut client);
			client
		};
		let (width, height, scale) = web.layout.get();
		(
			f64::from(x) * f64::from(width) * scale / f64::from(client.right.max(1)),
			f64::from(y) * f64::from(height) * scale / f64::from(client.bottom.max(1)),
		)
	}

	/// The pointer moved (a drag included); its leaving is tracked from the
	/// first move on.
	fn motion(&self, hwnd: HWND, lparam: LPARAM) {
		if !self.hovered.replace(true) {
			let mut track = TRACKMOUSEEVENT {
				cbSize:      size_of::<TRACKMOUSEEVENT>() as u32,
				dwFlags:     TME_LEAVE,
				hwndTrack:   hwnd,
				dwHoverTime: 0,
			};
			// SAFETY: a request of the declared size for this thread's window.
			unsafe { TrackMouseEvent(&mut track) };
		}
		let Some(web) = self.web() else {
			return;
		};
		let (x, y) = Self::at(hwnd, &web, input::lparam_point(lparam));
		let (buttons, held) = (self.buttons.get(), input::held());
		web.with_page(|page| page.input(&Input::Motion { x, y, buttons, held }));
	}

	/// Which click of a row a press of the button `bit` at `(x, y)` is.
	fn clicks(&self, bit: Buttons, (x, y): (i32, i32)) -> u32 {
		// SAFETY: plain queries of the message being handled and a setting.
		let (time, interval) = unsafe { (GetMessageTime(), GetDoubleClickTime()) };
		let last = self.press.get();
		let again = last.bit == bit
			&& time.wrapping_sub(last.time).cast_unsigned() <= interval
			&& (x - last.x).abs() <= CLICK_SLOP
			&& (y - last.y).abs() <= CLICK_SLOP;
		let count = if again { last.count + 1 } else { 1 };
		self.press.set(Press { bit, time, x, y, count });
		count
	}

	/// `button` went down or up: a press focuses the page, and the pointer
	/// stays the page's while a button is held.
	fn button(&self, hwnd: HWND, button: PointerButton, pressed: bool, lparam: LPARAM) {
		let Some(web) = self.web() else {
			return;
		};
		let point = input::lparam_point(lparam);
		let bit = bit(button);
		let clicks = if pressed {
			self.buttons.update(|held| held | bit);
			// SAFETY: this thread's own window takes the pointer and the
			// keyboard.
			unsafe {
				SetCapture(hwnd);
				SetFocus(hwnd);
			}
			self.clicks(bit, point)
		} else {
			self.buttons.update(|held| held & !bit);
			if self.buttons.get() == 0 {
				// SAFETY: releases the capture taken at the press.
				unsafe { ReleaseCapture() };
			}
			1
		};
		let (x, y) = Self::at(hwnd, &web, point);
		let input = Input::Button {
			x,
			y,
			button,
			pressed,
			buttons: self.buttons.get(),
			clicks,
			held: input::held(),
		};
		web.with_page(|page| page.input(&input));
	}

	/// The wheel turned over the page: scrolling in DOM sign (Shift turns a
	/// vertical wheel horizontal).
	fn wheel(&self, hwnd: HWND, horizontal: bool, wparam: WPARAM, lparam: LPARAM) {
		let Some(web) = self.web() else {
			return;
		};
		let (x, y) = input::lparam_point(lparam);
		let mut client = POINT { x, y };
		// SAFETY: converts a screen point for this thread's window.
		unsafe { ScreenToClient(hwnd, &mut client) };
		let (x, y) = Self::at(hwnd, &web, (client.x, client.y));
		let page = web.present.borrow().page();
		let notches = input::wheel_notches(wparam);
		let (mut dx, mut dy) = if horizontal {
			(notches * input::wheel_step(true, page.width), 0.0)
		} else {
			(0.0, -notches * input::wheel_step(false, page.height))
		};
		let held = input::held();
		if held.shift && dx == 0.0 {
			(dx, dy) = (dy, 0.0);
		}
		let (sx, sy) = web.density();
		web.with_page(|page| page.input(&Input::Scroll { x, y, dx: dx * sx, dy: dy * sy, held }));
	}

	/// A key went down or up: the app's shortcuts first for chords and
	/// function keys, then the page, as the key at its US position with
	/// the keysym of what it types (a named key's own). System keys go on
	/// to the default procedure too (Alt+F4, the window menu).
	fn key(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
		let pressed = matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN);
		let used = (!matches!(msg, WM_SYSKEYDOWN | WM_SYSKEYUP)).then_some(0);
		let message = KeyMessage::new(wparam, lparam);
		let held = input::held();
		if pressed
			&& (held.ctrl || held.alt || (VK_F1..=VK_F24).contains(&message.vk))
			&& let Some(shared) = self.shared.upgrade()
		{
			let msg = MSG {
				hwnd:    shared.hwnd(),
				message: msg,
				wParam:  wparam,
				lParam:  lparam,
				time:    0,
				pt:      POINT { x: 0, y: 0 },
			};
			if shared.key_down(&msg) {
				return Some(0);
			}
		}
		let typed = message
			.characters(message.key(held), held)
			.chars()
			.next()
			.filter(|ch| !ch.is_control() && !('\u{f700}'..='\u{f8ff}').contains(ch));
		// The physical key: `code` names Ctrl and the Windows key by role.
		let code = crate::keycodes::pc_roles(message.code());
		let Some(stroke) = keys::host_stroke(code, typed) else {
			tracing::debug!(?code, "a key the web engine has no keysym for");
			return used;
		};
		let Some(web) = self.web() else {
			return used;
		};
		if pressed
			&& let Some(command) = keys::clipboard_chord(stroke.code, stroke.sym, held)
			&& self.clipboard(&web, command, held.ctrl && held.shift)
		{
			return used;
		}
		let input =
			Input::Key { code: stroke.code, sym: stroke.sym, pressed, text: stroke.text, held };
		web.with_page(|page| page.input(&input));
		used
	}

	/// Carries the system clipboard to or from the engine's own for
	/// clipboard command `command` of `web`'s page; `true` when the key
	/// that asked is used up. A paste stages the system clipboard's text
	/// and HTML for the key's own paste (`plain`: its text alone, pasted by
	/// WebKit's `PasteAsPlainText` instead of the key). What a copy or cut
	/// puts on the engine's clipboard goes on the system's too.
	fn clipboard(&self, web: &Web, command: EditCommand, plain: bool) -> bool {
		let (Some(engine), Some(shared)) = (Engine::loaded(), self.shared.upgrade()) else {
			return false;
		};
		let owner = shared.hwnd();
		let mut used = false;
		web.with_page(|page| match (command, page.view()) {
			(EditCommand::Paste, view) => {
				let clip = clipboard::read(owner);
				let html = if plain { None } else { clip.html.as_deref() };
				engine.stage_paste(&clip.text.unwrap_or_default(), html);
				if plain && let Some(view) = view {
					view.edit(c"PasteAsPlainText");
					used = true;
				}
			},
			(EditCommand::Copy | EditCommand::Cut, Some(view)) => view.watch_copy(move |text| {
				// `None`: nothing was selected, so the clipboard stays.
				if let Some(text) = text.filter(|text| !text.is_empty()) {
					let data = ClipboardData { text: Some(text), ..ClipboardData::default() };
					clipboard::write(owner, &data);
				}
			}),
			_ => {},
		});
		used
	}
}

// --------------------------------------------------------------- views

/// The system clipboard, for a driven page's Edit commands.
#[cfg(feature = "webview-drive")]
struct Pasteboard(HWND);

#[cfg(feature = "webview-drive")]
impl Clipboard for Pasteboard {
	fn read(&self) -> ClipboardData {
		clipboard::read(self.0)
	}

	fn write(&self, data: &ClipboardData) {
		clipboard::write(self.0, data);
	}
}

/// One embedded web view.
struct Entry {
	/// Its page and where it shows.
	web:    Rc<Web>,
	/// The container: shows the part of the page its clip leaves, shaped to
	/// its corners minus its holes.
	frame:  HWND,
	/// The page window, at the page's box in `frame`.
	page:   HWND,
	/// How it shows.
	look:   WebViewLook,
	/// `frame` has a region.
	shaped: bool,
	/// Focus was asked for and has not landed: the page is not shown (a
	/// hidden window takes no focus).
	focus:  bool,
}

impl Entry {
	/// Whether it shows: the app shows it and its look is one a window can
	/// take (untransformed, opaque).
	fn shown(&self) -> bool {
		self.web.visible.get() && self.look.transform.is_none() && self.look.alpha >= 1.0
	}

	/// Places the container and the page window in it for the page's
	/// rectangle and look at `scale` pixels per point.
	fn arrange(&mut self, scale: f64) {
		let rect = self.web.present.borrow().page();
		let page = arrange(self.frame, rect, &self.look, &mut self.shaped, scale);
		// SAFETY: this thread's own child window.
		unsafe {
			SetWindowPos(
				self.page,
				std::ptr::null_mut(),
				page.left,
				page.top,
				page.right - page.left,
				page.bottom - page.top,
				SWP_NOZORDER | SWP_NOACTIVATE,
			);
		}
	}

	/// Shows the container while [`shown`](Self::shown); returns whether
	/// the page should draw (a driven page draws on while hidden: its
	/// scripts wait for its frames).
	fn show(&self) -> bool {
		let shown = self.shown();
		// SAFETY: this thread's own child window.
		unsafe { ShowWindow(self.frame, if shown { SW_SHOWNA } else { SW_HIDE }) };
		#[cfg(feature = "webview-drive")]
		let driven = self.web.driver.borrow().is_some();
		#[cfg(not(feature = "webview-drive"))]
		let driven = false;
		shown || driven
	}
}

/// A window's web views drawn by WPE WebKit.
pub struct Views(RefCell<Vec<Entry>>);

impl Views {
	/// None yet.
	pub const fn new() -> Self {
		Self(RefCell::new(Vec::new()))
	}

	/// Web view `id`'s page, while it exists.
	fn web(&self, id: WebViewId) -> Option<Rc<Web>> {
		self
			.0
			.borrow()
			.iter()
			.find(|entry| entry.web.id == id)
			.map(|entry| Rc::clone(&entry.web))
	}

	/// Embeds a web view loading `url` at `rect` in `shared`'s window, in
	/// front of the others, its data kept in `store` (through `proxy`: in
	/// the store of the proxy's realm beside it); a page that cannot exist
	/// reports why ([`WebViewEvent::Failed`]).
	pub fn create(
		&self,
		shared: &Rc<Shared>,
		url: &str,
		rect: Rect64,
		store: WebStore<'_>,
		proxy: Option<WebProxy<'_>>,
	) -> WebViewId {
		let proxied = proxy.and_then(|proxy| engine::proxied_name(store, proxy));
		let (store, family) = match &proxied {
			Some(name) => (WebStore::Named(name), engine::store_dir(store)),
			None => (store, None),
		};
		let id = WebViewId::next();
		let window = Rc::downgrade(shared);
		let frame = frame_window(shared.hwnd());
		let state = Rc::new(PageState {
			shared: window.clone(),
			id,
			web: RefCell::new(Weak::new()),
			buttons: Cell::new(0),
			hovered: Cell::new(false),
			press: Cell::default(),
			frame: RefCell::new(None),
		});
		let page = page_window(frame, &state);
		let web = Rc::new(Web {
			id,
			store: engine::store_dir(store),
			family,
			page: RefCell::new(None),
			present: RefCell::new(Presenter {
				window: page,
				state:  Rc::clone(&state),
				page:   rect,
				grab:   None,
				direct: None,
			}),
			visible: Cell::new(true),
			layout: Cell::new((0, 0, 0.0)),
			focused: Cell::new(false),
			#[cfg(feature = "webview-drive")]
			driver: RefCell::new(None),
			grabbing: RefCell::new(None),
		});
		state.web.replace(Rc::downgrade(&web));
		let scale = shared.scale.get();
		let mut entry = Entry {
			web: Rc::clone(&web),
			frame,
			page,
			look: WebViewLook::default(),
			shaped: false,
			focus: false,
		};
		entry.arrange(scale);
		entry.show();
		self.0.borrow_mut().push(entry);
		let engine = match Engine::get(Caps { clock: Some(display_clock()) }) {
			Ok(engine) => engine,
			Err(why) => {
				tracing::debug!("web view created without an engine");
				report(&window, id, WebViewEvent::Failed(why));
				return id;
			},
		};
		pump(engine.glib());
		let events = {
			let window = window.clone();
			Box::new(move |event| report(&window, id, event))
		};
		let page = match engine.page(store, proxy, events, sink(&web)) {
			Ok(page) => page,
			Err(why) => {
				tracing::warn!(error = %why, "cannot create a web page");
				report(&window, id, WebViewEvent::Failed(why));
				return id;
			},
		};
		tracing::debug!(id = id.0, store = store.kind(), "web view created");
		web.page.replace(Some(page));
		// The engine presents into the page window itself where it can, and
		// hands frames over only while they are grabbed.
		let window = web.present.borrow().window.addr();
		let presents = Cell::new(false);
		web.with_page(|page| presents.set(page.present_into(Some(window))));
		if presents.get() {
			let page = Rc::downgrade(&web);
			web.present.borrow_mut().direct = Some(Box::new(move |on| {
				if let Some(web) = page.upgrade() {
					web.with_page(|page| {
						page.present_into(on.then_some(window));
					});
				}
			}));
		}
		web.relayout(&WebViewLook::default(), scale);
		if !url.is_empty() {
			web.with_page(|page| page.load(url));
		}
		id
	}

	/// Places every web view again for a new DPI.
	pub fn rescale(&self, scale: f64) {
		let placed: Vec<(Rc<Web>, WebViewLook)> = self
			.0
			.borrow_mut()
			.iter_mut()
			.map(|entry| {
				entry.arrange(scale);
				(Rc::clone(&entry.web), entry.look.clone())
			})
			.collect();
		for (web, look) in placed {
			web.relayout(&look, scale);
		}
	}

	/// Moves web view `id` to `rect` (points) and, with `look`, gives it its
	/// container's region (corners, clip, holes) and input, placing it once
	/// for both; a transformed or translucent page hides. A page the new
	/// look hides or stops taking input gives the window the focus it held.
	pub fn update(&self, shared: &Shared, id: WebViewId, rect: Rect64, look: Option<&WebViewLook>) {
		let scale = shared.scale.get();
		let (web, kept, running, released) = {
			let mut views = self.0.borrow_mut();
			let Some(entry) = views.iter_mut().find(|entry| entry.web.id == id) else {
				return;
			};
			let held = holds_focus(entry.frame);
			entry.web.present.borrow_mut().page = rect;
			if let Some(look) = look {
				entry.look.clone_from(look);
			}
			entry.arrange(scale);
			let running = look.is_some().then(|| {
				// SAFETY: this thread's own child window.
				unsafe { EnableWindow(entry.frame, i32::from(entry.look.interactive)) };
				entry.show()
			});
			let released = held && !(entry.shown() && entry.look.interactive);
			(Rc::clone(&entry.web), entry.look.clone(), running, released)
		};
		if released {
			shared.take_focus_back();
		}
		if let Some(running) = running {
			web.with_page(|page| page.set_visible(running));
		}
		web.relayout(&kept, scale);
		self.settle_focus(id);
	}

	/// Stacks the containers in `order`, back to front, above the ones it
	/// leaves out.
	pub fn order(&self, order: &[WebViewId]) {
		let views = self.0.borrow();
		for id in order {
			if let Some(entry) = views.iter().find(|entry| entry.web.id == *id) {
				// SAFETY: this thread's own child window; only its z-order
				// changes.
				unsafe {
					SetWindowPos(
						entry.frame,
						HWND_TOP,
						0,
						0,
						0,
						0,
						SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
					);
				}
			}
		}
	}

	/// Shows or hides web view `id`; hiding it gives the window the focus
	/// the page held (a window that loses it by being hidden leaves the
	/// thread without a focus window).
	pub fn set_visible(&self, shared: &Shared, id: WebViewId, visible: bool) {
		let (web, running) = {
			let views = self.0.borrow();
			let Some(entry) = views.iter().find(|entry| entry.web.id == id) else {
				return;
			};
			if entry.web.visible.replace(visible) == visible {
				return;
			}
			if !visible && holds_focus(entry.frame) {
				shared.take_focus_back();
			}
			(Rc::clone(&entry.web), entry.show())
		};
		web.with_page(|page| page.set_visible(running));
		self.settle_focus(id);
	}

	/// Loads `url` in web view `id`.
	pub fn navigate(&self, id: WebViewId, url: &str) {
		if let Some(web) = self.web(id) {
			web.with_page(|page| page.load(url));
		}
	}

	/// Moves web view `id` through its history, reloads or stops it.
	pub fn go(&self, id: WebViewId, nav: WebNav) {
		if let Some(web) = self.web(id) {
			web.with_page(|page| page.go(nav));
		}
	}

	/// Gives web view `id` keyboard focus, or hands it back to the window.
	/// A request the page cannot take yet (not shown) waits
	/// ([`Self::settle_focus`]).
	pub fn focus(&self, shared: &Shared, id: WebViewId, on: bool) {
		let held = {
			let mut views = self.0.borrow_mut();
			let Some(entry) = views.iter_mut().find(|entry| entry.web.id == id) else {
				return;
			};
			entry.focus = on;
			!on && holds_focus(entry.frame)
		};
		if held {
			shared.take_focus_back();
		}
		if on {
			self.settle_focus(id);
		}
	}

	/// Moves keyboard focus into web view `id` when the app asked for it
	/// and its page can take it (shown and taking input).
	fn settle_focus(&self, id: WebViewId) {
		let page = {
			let mut views = self.0.borrow_mut();
			let Some(entry) = views.iter_mut().find(|entry| entry.web.id == id) else {
				return;
			};
			if !entry.focus || !entry.shown() || !entry.look.interactive {
				return;
			}
			entry.focus = false;
			entry.page
		};
		// SAFETY: this thread's own window, focused with no borrow held: its
		// focus event reaches the app from here.
		unsafe { SetFocus(page) };
	}

	/// Reports a still of web view `id`'s frame ([`WebViewEvent::Snapshot`]):
	/// the frame its window paints, or, where the engine presents into the
	/// window itself, its next frame, handed over for this. Nothing before
	/// the first frame, nor from a page that draws none in time.
	pub fn snapshot(&self, shared: &Rc<Shared>, id: WebViewId) {
		let Some(web) = self.web(id) else {
			return;
		};
		let window = Rc::downgrade(shared);
		let still = web.present.borrow().snapshot();
		if let Some(still) = still {
			report(&window, id, WebViewEvent::Snapshot(still));
			return;
		}
		let (width, height, _) = web.layout.get();
		let grabs = web.present.borrow().direct()
			&& width > 0
			&& height > 0
			&& web.grabbing.borrow().is_none();
		let Some(engine) = Engine::loaded().filter(|_| grabs) else {
			return;
		};
		let glib = engine.glib();
		let resume = {
			let web = Rc::downgrade(&web);
			move || {
				if let Some(web) = web.upgrade() {
					web.grabbing.take();
					web.present.borrow_mut().grab(None);
				}
			}
		};
		let timeout = glib.after(STILL_PATIENCE, resume.clone());
		web.grabbing.replace(Some(Box::new(move |still| {
			glib.cancel(timeout);
			// Out of the engine's frame callback before it presents again.
			glib.after(0, resume);
			report(&window, id, WebViewEvent::Snapshot(still));
		})));
		web.present
			.borrow_mut()
			.grab(Some(f64::from(width) / f64::from(height)));
	}

	/// Says where web view `id`'s Web Inspector is (`None` without such a
	/// view or a page): WPE WebKit inspects pages through its server.
	pub fn inspect(&self, id: WebViewId) -> Option<WebInspector> {
		let web = self.web(id)?;
		let page = web.page.try_borrow().ok()?;
		page.as_ref()?.inspect()
	}

	/// Erases every cookie, storage and cache entry of `store` and of the
	/// proxied stores beside it this window's pages keep theirs in (nothing
	/// for a private one), then reloads this window's pages keeping their
	/// data there. Before any page loaded the engine, the store's
	/// directories are removed.
	pub fn clear(&self, store: WebStore<'_>) {
		let Some(dir) = engine::store_dir(store) else {
			return;
		};
		let Some(engine) = Engine::loaded() else {
			engine::remove_store(&dir);
			return;
		};
		let webs: Vec<Rc<Web>> = self
			.0
			.borrow()
			.iter()
			.map(|entry| Rc::clone(&entry.web))
			.collect();
		let mut dirs = vec![dir.clone()];
		for own in webs
			.iter()
			.filter(|web| web.family.as_ref() == Some(&dir))
			.filter_map(|web| web.store.clone())
		{
			if !dirs.contains(&own) {
				dirs.push(own);
			}
		}
		for dir in dirs {
			let pages: Vec<Weak<Web>> = webs
				.iter()
				.filter(|web| web.store.as_ref() == Some(&dir))
				.map(Rc::downgrade)
				.collect();
			tracing::debug!(pages = pages.len(), "erasing website data");
			engine.clear(&dir, move || {
				for web in pages.iter().filter_map(Weak::upgrade) {
					web.with_page(|page| page.go(WebNav::Reload));
				}
			});
		}
	}

	/// Runs `op` on web view `id`'s page (driven from its first call on);
	/// `None` when the answer follows as [`WebViewEvent::Answer`].
	#[cfg(feature = "webview-drive")]
	pub fn call(
		&self,
		shared: &Rc<Shared>,
		id: WebViewId,
		call: u64,
		op: WebCall,
	) -> Option<Result<WebAnswer, String>> {
		let Some(web) = self.web(id) else {
			return Some(Err(format!("no web view {}", id.0)));
		};
		let Some(engine) = Engine::loaded() else {
			return Some(Err(String::from("the page did not load: no web engine")));
		};
		if web.driver.borrow().is_none() {
			let window = Rc::downgrade(shared);
			let events = Box::new(move |event| report(&window, id, event));
			let clipboard = Rc::new(Pasteboard(shared.hwnd()));
			let Some(driver) = drive::Driver::new(engine, &web, clipboard, events) else {
				tracing::warn!(id = id.0, "cannot start driving a web view");
				return Some(Err(String::from("the page did not load")));
			};
			web.driver.replace(Some(driver));
			web.with_page(|page| page.set_visible(true));
		}
		let driver = web.driver.borrow();
		driver.as_ref().and_then(|driver| driver.call(call, op))
	}

	/// Removes web view `id`, giving the window the focus its page held
	/// (destroying a window that has it leaves the thread without a focus
	/// window).
	pub fn destroy(&self, shared: &Shared, id: WebViewId) {
		let entry = {
			let mut views = self.0.borrow_mut();
			let Some(at) = views.iter().position(|entry| entry.web.id == id) else {
				return;
			};
			views.swap_remove(at)
		};
		tracing::debug!(id = id.0, "web view destroyed");
		if holds_focus(entry.frame) {
			shared.take_focus_back();
		}
		close(&entry);
	}

	/// Removes every web view (the window is going).
	pub fn close_all(&self) {
		let views = std::mem::take(&mut *self.0.borrow_mut());
		for entry in &views {
			close(entry);
		}
	}
}

/// Stops `entry`'s page and destroys its windows.
fn close(entry: &Entry) {
	entry.web.close(Vec::new());
	// SAFETY: this thread's own child window, destroyed once (its page
	// window goes with it).
	unsafe { DestroyWindow(entry.frame) };
}

/// Where `web`'s frames go: its presenter, then its page for what the
/// presenter asks back.
fn sink(web: &Rc<Web>) -> Sink {
	let web = Rc::downgrade(web);
	Sink {
		frame: Box::new(move |frame| {
			let Some(web) = web.upgrade() else {
				return;
			};
			let effects = web.present.borrow_mut().frame(frame);
			web.apply(effects);
		}),
		gone:  Box::new(|_| {}),
	}
}
