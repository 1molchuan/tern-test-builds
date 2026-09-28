//! The window: class registration, the message loop, the window procedure
//! and [`Shared`], the state it shares with the [`Host`]. Input, resizes,
//! frames, timers and wakes are dispatched to the [`App`] from here.

use std::{
	cell::{Cell, OnceCell, RefCell},
	ffi::c_void,
	mem, ptr,
	rc::Rc,
	sync::Arc,
};

use windows_sys::{
	Win32::{
		Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
		Graphics::{
			Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute},
			Gdi::{
				BeginPaint, CreateSolidBrush, EndPaint, FillRect, GetMonitorInfoW, HBRUSH,
				MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, PAINTSTRUCT, ScreenToClient,
			},
		},
		System::{
			LibraryLoader::GetModuleHandleW,
			Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
			SystemServices::{MK_LBUTTON, MK_MBUTTON, MK_RBUTTON},
		},
		UI::{
			Controls::WM_MOUSELEAVE,
			HiDpi::{
				AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
				SetProcessDpiAwarenessContext,
			},
			Input::{
				Ime::ISC_SHOWUICOMPOSITIONWINDOW,
				KeyboardAndMouse::{
					GetDoubleClickTime, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT,
					TrackMouseEvent, VK_F11, VK_PROCESSKEY,
				},
			},
			WindowsAndMessaging::{
				CREATESTRUCTW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow,
				DispatchMessageW, GWL_EXSTYLE, GWL_STYLE, GWLP_USERDATA, GetClientRect, GetCursorPos,
				GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowPlacement, HTCAPTION,
				HTCLIENT, HWND_TOP, IDC_ARROW, IDC_CROSS, IDC_HAND, IDC_IBEAM, IDC_NO, IDC_SIZEALL,
				IDI_APPLICATION, IsZoomed, KillTimer, LoadCursorW, LoadIconW, MINMAXINFO, MSG,
				PostQuitMessage, RegisterClassExW, SIZE_MINIMIZED, SM_CXDOUBLECLK, SM_CYDOUBLECLK,
				SPI_GETCLIENTAREAANIMATION, SW_MAXIMIZE, SW_RESTORE, SW_SHOWNORMAL, SWP_FRAMECHANGED,
				SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SendMessageW,
				SetCursor, SetTimer, SetWindowLongPtrW, SetWindowPlacement, SetWindowPos, ShowWindow,
				SystemParametersInfoW, TranslateMessage, WINDOWPLACEMENT, WM_APP, WM_CAPTURECHANGED,
				WM_CHAR, WM_DESTROY, WM_DPICHANGED, WM_ENTERSIZEMOVE, WM_ERASEBKGND, WM_EXITSIZEMOVE,
				WM_GETMINMAXINFO, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_SETCONTEXT,
				WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP, WM_KILLFOCUS, WM_LBUTTONDOWN,
				WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE,
				WM_MOUSEWHEEL, WM_NCCREATE, WM_NCLBUTTONDOWN, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
				WM_SETCURSOR, WM_SETFOCUS, WM_SETTINGCHANGE, WM_SIZE, WM_SYSCHAR, WM_SYSKEYDOWN,
				WM_SYSKEYUP, WM_TIMER, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_POPUP,
			},
		},
	},
	core::{BOOL, PCWSTR, w},
};

use super::{
	clock::{self, Pacer},
	host::Host,
	ime,
	input::{self, KeyMessage},
	tooltip::Tooltip,
};
use crate::{
	App, Cursor, Event, FrameTime, MouseButton, Point, Rect, ScrollPhase, Size, WindowOptions,
	conventions::{self, Binding, Keymap, MultiClick, Press, TextInput},
};

/// Posted by the [`Pacer`] once per display refresh while frames are
/// wanted.
const WM_TICK: u32 = WM_APP;
/// Posted by [`Proxy::wake`](crate::Proxy::wake).
pub const WM_WAKE: u32 = WM_APP + 1;
/// Timer id of [`Host::request_frame_after`].
const FRAME_TIMER: usize = 1;
/// The window class.
const CLASS: PCWSTR = w!("StencilWindow");
/// Points per inch at scale 1.
const BASE_DPI: f64 = 96.0;

/// The app together with the host handle it is called with.
struct Client {
	/// The application.
	app:  Box<dyn App>,
	/// The handle passed to every callback.
	host: Host,
}

/// Host requests that must run after the app callback returns (they enter
/// modal loops or re-enter the window procedure).
pub enum Deferred {
	/// Move the window with the pointer (title-bar drag).
	Drag,
	/// Maximize or restore.
	TitlebarDoubleClick,
	/// Destroy the window, ending the message loop.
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

/// The windowed placement full screen replaced.
struct Restore {
	/// `GWL_STYLE` before full screen.
	style:     isize,
	/// Position, size and show state before full screen.
	placement: WINDOWPLACEMENT,
}

/// Everything the window procedure and the [`Host`] share.
pub struct Shared {
	/// The window (null until `WM_NCCREATE`).
	hwnd:              Cell<HWND>,
	/// The executable module.
	instance:          HINSTANCE,
	/// Minimum client size in points.
	min_size:          Size,
	/// Background painted until the first frame.
	background:        HBRUSH,
	/// The app and host; `None` before attach and while a callback runs.
	client:            RefCell<Option<Client>>,
	/// `attach` ran and the window is not destroyed.
	attached:          Cell<bool>,
	/// Host actions to perform once the current callback returns.
	deferred:          RefCell<Vec<Deferred>>,
	/// Events, resizes and wakes that arrived re-entrantly.
	queued:            RefCell<Vec<Queued>>,
	/// The frame clock.
	pacer:             OnceCell<Arc<Pacer>>,
	/// The app asked for another frame.
	frame_requested:   Cell<bool>,
	/// A frame ran; the background is no longer painted.
	framed:            Cell<bool>,
	/// When the pending `request_frame_after` timer is due.
	timer_deadline:    Cell<Option<f64>>,
	/// Client size (px) and DPI last delivered to [`App::resized`].
	delivered:         Cell<Option<(i32, i32, u32)>>,
	/// Client size in points.
	pub size:          Cell<Size>,
	/// Device px per point.
	pub scale:         Cell<f64>,
	/// Requested cursor.
	cursor:            Cell<Cursor>,
	/// `TrackMouseEvent` is armed: the pointer is over the client area.
	tracking:          Cell<bool>,
	/// Mouse buttons held since a press in the client area (bit per
	/// [`MouseButton`]); the window has mouse capture while non-zero.
	buttons:           Cell<u8>,
	/// Previous press, for click counting.
	last_press:        Cell<Option<Press>>,
	/// A left-button press is being dispatched (window drags allowed).
	pub pressing:      Cell<bool>,
	/// Caret rect of the focused text field; `Some` enables text input.
	caret:             Cell<Option<Rect>>,
	/// A non-empty IME composition was reported.
	marked:            Cell<bool>,
	/// High surrogate of a `WM_CHAR` pair awaiting its low half.
	high_surrogate:    Cell<Option<u16>>,
	/// The native tooltip.
	tooltip:           RefCell<Option<Tooltip>>,
	/// Inside the system's size/move loop.
	pub live_resizing: Cell<bool>,
	/// Windowed placement while in full screen.
	fullscreen:        RefCell<Option<Restore>>,
	/// Last reported dark theme.
	pub dark:          Cell<bool>,
	/// Last reported Reduce Motion setting.
	pub reduce_motion: Cell<bool>,
}

/// Sets up the process and window and runs the message loop; exits the
/// process when the window is destroyed.
pub fn run(options: WindowOptions, app: Box<dyn App>) -> ! {
	// SAFETY: process-wide setting, before any window exists; fails
	// harmlessly when a manifest already chose the awareness.
	unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
	// SAFETY: a null name is the executable's own module.
	let instance = unsafe { GetModuleHandleW(ptr::null()) };
	register_class(instance);
	let shared = Rc::new(Shared::new(instance, &options));
	let title: Vec<u16> = options.title.encode_utf16().chain([0]).collect();
	// SAFETY: the class is registered; `shared` outlives the window (this
	// function never returns) and is what `WM_NCCREATE` stores.
	let hwnd = unsafe {
		CreateWindowExW(
			0,
			CLASS,
			title.as_ptr(),
			WS_OVERLAPPEDWINDOW,
			CW_USEDEFAULT,
			CW_USEDEFAULT,
			CW_USEDEFAULT,
			CW_USEDEFAULT,
			ptr::null_mut(),
			ptr::null_mut(),
			instance,
			Rc::as_ptr(&shared).cast(),
		)
	};
	assert!(!hwnd.is_null(), "CreateWindowExW failed: {}", std::io::Error::last_os_error());
	shared.place(options.size);
	shared.attach(app);
	// SAFETY: `hwnd` is the window created above.
	unsafe { ShowWindow(hwnd, SW_SHOWNORMAL) };
	// SAFETY: `MSG` is plain data; all-zero is valid.
	let mut msg: MSG = unsafe { mem::zeroed() };
	loop {
		// SAFETY: `msg` is writable; all windows of this thread.
		let got = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
		if got <= 0 {
			break;
		}
		if shared.key_down(&msg) {
			continue;
		}
		// SAFETY: `msg` was filled by `GetMessageW`.
		unsafe {
			TranslateMessage(&msg);
			DispatchMessageW(&msg);
		}
	}
	std::process::exit(0)
}

/// Registers the window class (no background brush: the app paints every
/// pixel, and `WM_PAINT` fills the background before the first frame).
fn register_class(instance: HINSTANCE) {
	let class = WNDCLASSEXW {
		cbSize:        mem::size_of::<WNDCLASSEXW>() as u32,
		style:         0,
		lpfnWndProc:   Some(window_proc),
		cbClsExtra:    0,
		cbWndExtra:    0,
		hInstance:     instance,
		// SAFETY: shared system icon and cursor resources.
		hIcon:         unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) },
		// SAFETY: as above.
		hCursor:       unsafe { LoadCursorW(ptr::null_mut(), IDC_ARROW) },
		hbrBackground: ptr::null_mut(),
		lpszMenuName:  ptr::null(),
		lpszClassName: CLASS,
		hIconSm:       ptr::null_mut(),
	};
	// SAFETY: `class` is fully initialized and its strings are static.
	let atom = unsafe { RegisterClassExW(&class) };
	assert!(atom != 0, "RegisterClassExW failed: {}", std::io::Error::last_os_error());
}

/// The window procedure: finds [`Shared`] in `GWLP_USERDATA` (stored by
/// `WM_NCCREATE`) and lets it handle the message; default processing
/// otherwise.
unsafe extern "system" fn window_proc(
	hwnd: HWND,
	msg: u32,
	wparam: WPARAM,
	lparam: LPARAM,
) -> LRESULT {
	if msg == WM_NCCREATE {
		// SAFETY: `lParam` of `WM_NCCREATE` is the `CREATESTRUCTW` whose
		// create parameter `run` set to its `Shared`.
		let shared = unsafe { (*(lparam as *const CREATESTRUCTW)).lpCreateParams }.cast::<Shared>();
		// SAFETY: `shared` is live for the process (see `run`).
		unsafe {
			(*shared).hwnd.set(hwnd);
			SetWindowLongPtrW(hwnd, GWLP_USERDATA, shared as isize);
		}
	}
	// SAFETY: reading this window's user data.
	let shared = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Shared;
	// SAFETY: set above to the `Shared` that `run` keeps alive until the
	// process exits; only shared references are ever made.
	let handled = unsafe { shared.as_ref() }.and_then(|shared| shared.handle(msg, wparam, lparam));
	// SAFETY: default processing of the message with its own parameters.
	handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

impl Shared {
	/// Host state before the window exists.
	fn new(instance: HINSTANCE, options: &WindowOptions) -> Self {
		let [r, g, b, _] = options
			.background
			.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u32);
		// SAFETY: plain GDI object creation (lives for the process).
		let background = unsafe { CreateSolidBrush(r | (g << 8) | (b << 16)) };
		Self {
			hwnd: Cell::new(ptr::null_mut()),
			instance,
			min_size: options.min_size,
			background,
			client: RefCell::new(None),
			attached: Cell::new(false),
			deferred: RefCell::new(Vec::new()),
			queued: RefCell::new(Vec::new()),
			pacer: OnceCell::new(),
			frame_requested: Cell::new(false),
			framed: Cell::new(false),
			timer_deadline: Cell::new(None),
			delivered: Cell::new(None),
			size: Cell::new(options.size),
			scale: Cell::new(1.0),
			cursor: Cell::new(Cursor::Arrow),
			tracking: Cell::new(false),
			buttons: Cell::new(0),
			last_press: Cell::new(None),
			pressing: Cell::new(false),
			caret: Cell::new(None),
			marked: Cell::new(false),
			high_surrogate: Cell::new(None),
			tooltip: RefCell::new(None),
			live_resizing: Cell::new(false),
			fullscreen: RefCell::new(None),
			dark: Cell::new(false),
			reduce_motion: Cell::new(false),
		}
	}

	/// The window handle.
	pub const fn hwnd(&self) -> HWND {
		self.hwnd.get()
	}

	/// Handles `msg`; `None` asks for default processing.
	fn handle(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
		match msg {
			WM_TICK => self.tick(),
			WM_WAKE => self.wake(),
			WM_TIMER if wparam == FRAME_TIMER => {
				// SAFETY: kills this window's own timer.
				unsafe { KillTimer(self.hwnd(), FRAME_TIMER) };
				self.timer_deadline.set(None);
				self.request_frame();
			},
			WM_PAINT => self.paint(),
			WM_ERASEBKGND => return Some(1),
			WM_SIZE if wparam != SIZE_MINIMIZED as usize => {
				self.notify_resize();
				if let Some(tooltip) = self.tooltip.borrow().as_ref() {
					tooltip.resize();
				}
			},
			WM_DPICHANGED => {
				// SAFETY: `lParam` of `WM_DPICHANGED` is the suggested window
				// rect.
				let rect = unsafe { *(lparam as *const RECT) };
				// SAFETY: resizing this window to the system's suggestion.
				unsafe {
					SetWindowPos(
						self.hwnd(),
						ptr::null_mut(),
						rect.left,
						rect.top,
						rect.right - rect.left,
						rect.bottom - rect.top,
						SWP_NOZORDER | SWP_NOACTIVATE,
					);
				}
				self.notify_resize();
			},
			WM_GETMINMAXINFO => {
				// SAFETY: `lParam` of `WM_GETMINMAXINFO` is a writable
				// `MINMAXINFO`.
				let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
				let (width, height) = self.frame_size(self.min_size);
				info.ptMinTrackSize = POINT { x: width, y: height };
			},
			WM_ENTERSIZEMOVE => self.live_resizing.set(true),
			WM_EXITSIZEMOVE => {
				self.live_resizing.set(false);
				self.request_frame();
			},
			WM_SETCURSOR if (lparam & 0xffff) as u32 == HTCLIENT => {
				self.apply_cursor();
				return Some(1);
			},
			WM_MOUSEMOVE => self.pointer_moved(wparam, lparam),
			WM_MOUSELEAVE => {
				self.tracking.set(false);
				if self.buttons.get() == 0 {
					self.dispatch(Event::PointerLeave);
				}
			},
			WM_LBUTTONDOWN => self.pointer_button(MouseButton::Left, true, lparam),
			WM_LBUTTONUP => self.pointer_button(MouseButton::Left, false, lparam),
			WM_RBUTTONDOWN => self.pointer_button(MouseButton::Right, true, lparam),
			WM_RBUTTONUP => self.pointer_button(MouseButton::Right, false, lparam),
			WM_MBUTTONDOWN => self.pointer_button(MouseButton::Middle, true, lparam),
			WM_MBUTTONUP => self.pointer_button(MouseButton::Middle, false, lparam),
			WM_CAPTURECHANGED if lparam as HWND != self.hwnd() => self.buttons.set(0),
			WM_MOUSEWHEEL | WM_MOUSEHWHEEL => self.wheel(msg == WM_MOUSEHWHEEL, wparam, lparam),
			WM_KEYUP | WM_SYSKEYUP => {
				let key = KeyMessage::new(wparam, lparam);
				let held = input::held();
				let logical = key.key(held);
				let event = Event::Key {
					key:    logical,
					chars:  key.characters(logical, held),
					mods:   held.modifiers(Keymap::Pc),
					repeat: false,
					down:   false,
				};
				if !self.dispatch(event) {
					return None;
				}
			},
			WM_CHAR => self.typed(wparam as u16),
			// Alt+letter has no menu to open: no beep. Alt+Space still opens
			// the window menu.
			WM_SYSCHAR if wparam != usize::from(b' ') => {},
			WM_SETFOCUS => {
				if self.caret.get().is_some() {
					self.place_ime();
				}
				self.dispatch(Event::WindowFocus(true));
			},
			WM_KILLFOCUS => {
				self.dispatch(Event::WindowFocus(false));
			},
			WM_SETTINGCHANGE => {
				self.settings_changed();
				return None;
			},
			WM_IME_SETCONTEXT => {
				// The app draws the composition inline.
				let lparam = lparam & !(ISC_SHOWUICOMPOSITIONWINDOW as LPARAM);
				// SAFETY: default processing with the adjusted flags.
				return Some(unsafe { DefWindowProcW(self.hwnd(), msg, wparam, lparam) });
			},
			WM_IME_STARTCOMPOSITION => self.place_ime(),
			WM_IME_COMPOSITION => self.composition(lparam as u32),
			WM_IME_ENDCOMPOSITION => {
				self.end_composition();
				return None;
			},
			WM_DESTROY => self.detach(),
			_ => return None,
		}
		Some(0)
	}

	/// Centers the window on its monitor's work area with a client area of
	/// `size` points at the window's DPI.
	fn place(&self, size: Size) {
		let (width, height) = self.frame_size(size);
		let work = monitor_rect(self.hwnd(), true);
		let width = width.min(work.right - work.left);
		let height = height.min(work.bottom - work.top);
		let x = work.left + (work.right - work.left - width) / 2;
		let y = work.top + (work.bottom - work.top - height) / 2;
		// SAFETY: positioning this thread's window.
		unsafe {
			SetWindowPos(
				self.hwnd(),
				ptr::null_mut(),
				x,
				y,
				width,
				height,
				SWP_NOZORDER | SWP_NOACTIVATE,
			);
		}
	}

	/// Outer window size (px) whose client area is `size` points at the
	/// window's DPI and styles.
	fn frame_size(&self, size: Size) -> (i32, i32) {
		let hwnd = self.hwnd();
		// SAFETY: plain queries of this window.
		let (dpi, style, ex_style) = unsafe {
			(
				GetDpiForWindow(hwnd),
				GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
				GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
			)
		};
		let scale = f64::from(dpi.max(1)) / BASE_DPI;
		let mut rect = RECT {
			left:   0,
			top:    0,
			right:  (size.width * scale).round() as i32,
			bottom: (size.height * scale).round() as i32,
		};
		// SAFETY: `rect` is writable.
		unsafe { AdjustWindowRectExForDpi(&mut rect, style, 0, ex_style, dpi) };
		(rect.right - rect.left, rect.bottom - rect.top)
	}

	/// Starts the frame clock, tooltip and settings, installs the app, and
	/// runs `attached` followed by the first resize + frame.
	fn attach(self: &Rc<Self>, app: Box<dyn App>) {
		let hwnd = self.hwnd();
		self.dark.set(dark_theme());
		self.reduce_motion.set(reduce_motion());
		set_dark_title_bar(hwnd, self.dark.get());
		let _ = self.pacer.set(Pacer::start(hwnd, WM_TICK));
		self.tooltip.replace(Tooltip::new(hwnd, self.instance));
		ime::enable(hwnd, false);
		self.measure();
		self
			.client
			.replace(Some(Client { app, host: Host::new(Rc::clone(self)) }));
		self.attached.set(true);
		self.with_client(|app, host| app.attached(host));
		self.notify_resize();
	}

	/// Stops the frame clock and timer and ends the message loop.
	fn detach(&self) {
		self.attached.set(false);
		if let Some(pacer) = self.pacer.get() {
			pacer.stop();
		}
		// SAFETY: this window's own timer; harmless when not set.
		unsafe {
			KillTimer(self.hwnd(), FRAME_TIMER);
			PostQuitMessage(0);
		}
	}

	/// Reads the client size and DPI into `size` and `scale`; returns the
	/// client size in px and the DPI.
	fn measure(&self) -> (i32, i32, u32) {
		let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
		// SAFETY: plain queries of this window.
		let dpi = unsafe {
			GetClientRect(self.hwnd(), &mut rect);
			GetDpiForWindow(self.hwnd())
		};
		let scale = f64::from(dpi.max(1)) / BASE_DPI;
		let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
		self.scale.set(scale);
		self
			.size
			.set(Size { width: f64::from(width) / scale, height: f64::from(height) / scale });
		(width, height, dpi)
	}

	/// Size or DPI changed: `resized` then a synchronous `frame`.
	fn notify_resize(&self) {
		if !self.attached.get() {
			return;
		}
		let measured = self.measure();
		if measured.0 <= 0 || measured.1 <= 0 || self.delivered.get() == Some(measured) {
			return;
		}
		let (size, scale) = (self.size.get(), self.scale.get());
		let requested = self.frame_requested.replace(false);
		let now = clock::now();
		let ran = self.with_client(|app, host| {
			app.resized(host, size, scale);
			app.frame(host, FrameTime { now, target: now });
		});
		if ran.is_none() {
			self.frame_requested.set(requested);
			self.queued.borrow_mut().push(Queued::Resize);
			return;
		}
		self.delivered.set(Some(measured));
		self.framed.set(true);
		self.pace();
	}

	/// Requests a frame on the next display refresh.
	pub fn request_frame(&self) {
		self.frame_requested.set(true);
		if self.attached.get() {
			self.pace();
		}
	}

	/// Requests a frame after `seconds`; an earlier pending deadline wins.
	pub fn request_frame_after(&self, seconds: f64) {
		if seconds <= 0.0 {
			self.request_frame();
			return;
		}
		let due = clock::now() + seconds;
		if self
			.timer_deadline
			.get()
			.is_some_and(|deadline| deadline <= due)
		{
			return;
		}
		let ms = (seconds * 1000.0).ceil().min(f64::from(u32::MAX)) as u32;
		// SAFETY: (re)arms this window's own timer.
		unsafe { SetTimer(self.hwnd(), FRAME_TIMER, ms.max(1), None) };
		self.timer_deadline.set(Some(due));
	}

	/// Ticks while a frame is requested.
	fn pace(&self) {
		if let Some(pacer) = self.pacer.get() {
			pacer.want(self.frame_requested.get());
		}
	}

	/// A display refresh: one `frame` if requested.
	fn tick(&self) {
		let Some(pacer) = self.pacer.get() else {
			return;
		};
		pacer.ticked();
		if !self.frame_requested.get() || !self.attached.get() {
			pacer.want(false);
			return;
		}
		self.frame_requested.set(false);
		let now = clock::now();
		let time = FrameTime { now, target: now + pacer.period() };
		if self
			.with_client(|app, host| app.frame(host, time))
			.is_none()
		{
			self.frame_requested.set(true);
		}
		self.framed.set(true);
		self.pace();
	}

	/// `WM_PAINT`: validates the window, fills the background until the app
	/// has drawn, and asks for a frame (the window was exposed or restored).
	fn paint(&self) {
		// SAFETY: `PAINTSTRUCT` is plain data; all-zero is valid.
		let mut paint: PAINTSTRUCT = unsafe { mem::zeroed() };
		// SAFETY: paired Begin/EndPaint on this window; the brush lives for
		// the process.
		unsafe {
			let dc = BeginPaint(self.hwnd(), &mut paint);
			if !self.framed.get() && !dc.is_null() {
				FillRect(dc, &paint.rcPaint, self.background);
			}
			EndPaint(self.hwnd(), &paint);
		}
		self.request_frame();
	}

	/// Runs `f` with the app and host, then performs deferred work. Returns
	/// `None` when the app is already running a callback (re-entrancy).
	fn with_client<R>(&self, f: impl FnOnce(&mut dyn App, &mut Host) -> R) -> Option<R> {
		let mut client = self.client.borrow_mut().take()?;
		let result = f(client.app.as_mut(), &mut client.host);
		self.restore_client(client);
		Some(result)
	}

	/// Puts the client back and drains deferred actions and queued work.
	fn restore_client(&self, client: Client) {
		self.client.replace(Some(client));
		loop {
			let deferred = mem::take(&mut *self.deferred.borrow_mut());
			let queued = mem::take(&mut *self.queued.borrow_mut());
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

	/// Queues a host action to run after the current callback.
	pub fn defer(&self, action: Deferred) {
		self.deferred.borrow_mut().push(action);
	}

	/// Executes a deferred host action.
	fn perform(&self, action: Deferred) {
		let hwnd = self.hwnd();
		match action {
			Deferred::Drag => {
				if self.is_fullscreen() {
					return;
				}
				let mut cursor = POINT { x: 0, y: 0 };
				self.buttons.set(0);
				// SAFETY: hands the press to the system's move loop, exactly
				// like a press on the caption; returns when it ends.
				unsafe {
					GetCursorPos(&mut cursor);
					ReleaseCapture();
					let packed = (cursor.x as u16 as isize) | ((cursor.y as u16 as isize) << 16);
					SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as WPARAM, packed);
				}
			},
			Deferred::TitlebarDoubleClick => {
				if self.is_fullscreen() {
					return;
				}
				// SAFETY: plain show-state changes of this window.
				unsafe {
					let command = if IsZoomed(hwnd) != 0 {
						SW_RESTORE
					} else {
						SW_MAXIMIZE
					};
					ShowWindow(hwnd, command);
				}
			},
			// SAFETY: destroys this thread's window; `WM_DESTROY` ends the loop.
			Deferred::Quit => unsafe {
				DestroyWindow(hwnd);
			},
		}
	}

	/// Delivers a [`Proxy::wake`](crate::Proxy::wake) to the app (queued when
	/// a callback is running).
	fn wake(&self) {
		if !self.attached.get() {
			return;
		}
		if self.with_client(|app, host| app.wake(host)).is_none() {
			self.queued.borrow_mut().push(Queued::Wake);
		}
	}

	/// Delivers an event to the app; returns whether it was consumed.
	fn dispatch(&self, event: Event) -> bool {
		if !self.attached.get() {
			return false;
		}
		let taken = self.client.borrow_mut().take();
		let Some(mut client) = taken else {
			self.queued.borrow_mut().push(Queued::Event(event));
			return false;
		};
		let consumed = client.app.event(&mut client.host, event);
		self.restore_client(client);
		consumed
	}

	/// Key-down, before `TranslateMessage`: [`Event::Key`] first, then
	/// (unconsumed) the Edit-menu and clipboard equivalents, the text
	/// field's key bindings while text input is on, and F11 full screen.
	/// Returns `true` when the key is used up (no `WM_CHAR`, no default
	/// processing); keys the IME is processing are left alone.
	fn key_down(&self, msg: &MSG) -> bool {
		if msg.hwnd != self.hwnd()
			|| !matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
			|| !self.attached.get()
		{
			return false;
		}
		let key = KeyMessage::new(msg.wParam, msg.lParam);
		if key.vk == VK_PROCESSKEY {
			return false;
		}
		let held = input::held();
		let logical = key.key(held);
		let event = Event::Key {
			key:    logical,
			chars:  key.characters(logical, held),
			mods:   held.modifiers(Keymap::Pc),
			repeat: key.repeat(),
			down:   true,
		};
		if self.dispatch(event) {
			return true;
		}
		let text_input = if self.caret.get().is_some() {
			TextInput::On
		} else {
			TextInput::Off
		};
		match conventions::binding(logical, held, Keymap::Pc, text_input) {
			Some(Binding::Menu(command)) => return self.dispatch(Event::Command(command)),
			Some(Binding::Text(command)) => {
				if let Some(command) = command {
					self.dispatch(Event::Command(command));
				}
				return true;
			},
			None => {},
		}
		if let Some(command) = input::clipboard_command(logical, held) {
			return self.dispatch(Event::Command(command));
		}
		if key.vk == VK_F11 && held == conventions::Held::default() {
			self.toggle_fullscreen();
			return true;
		}
		false
	}

	/// `WM_CHAR`: typed text for the focused field (surrogate pairs joined,
	/// control characters dropped: their keys arrive as commands).
	fn typed(&self, unit: u16) {
		if self.caret.get().is_none() {
			self.high_surrogate.set(None);
			return;
		}
		let units = match (self.high_surrogate.take(), unit) {
			(_, 0xd800..=0xdbff) => {
				self.high_surrogate.set(Some(unit));
				return;
			},
			(Some(high), 0xdc00..=0xdfff) => vec![high, unit],
			(_, unit) => vec![unit],
		};
		let text: String = char::decode_utf16(units)
			.filter_map(Result::ok)
			.filter(|ch| !ch.is_control())
			.collect();
		if !text.is_empty() {
			self.dispatch(Event::Text(text));
		}
	}

	/// Converts a client-area `lParam` point (px) to view points.
	fn point(&self, (x, y): (i32, i32)) -> Point {
		let scale = self.scale.get();
		Point { x: f64::from(x) / scale, y: f64::from(y) / scale }
	}

	/// Hover or drag movement; arms the leave notification.
	fn pointer_moved(&self, wparam: WPARAM, lparam: LPARAM) {
		if !self.tracking.replace(true) {
			let mut track = TRACKMOUSEEVENT {
				cbSize:      mem::size_of::<TRACKMOUSEEVENT>() as u32,
				dwFlags:     TME_LEAVE,
				hwndTrack:   self.hwnd(),
				dwHoverTime: 0,
			};
			// SAFETY: `track` is sized and names this window.
			unsafe { TrackMouseEvent(&mut track) };
		}
		let buttons = (MK_LBUTTON | MK_RBUTTON | MK_MBUTTON) as WPARAM;
		self.dispatch(Event::PointerMove {
			pos:     self.point(input::lparam_point(lparam)),
			pressed: wparam & buttons != 0,
			mods:    input::held().modifiers(Keymap::Pc),
		});
	}

	/// Mouse press or release, with mouse capture while any button is held
	/// and click counts like AppKit's at the system's double-click time and
	/// distance.
	fn pointer_button(&self, button: MouseButton, down: bool, lparam: LPARAM) {
		let pos = self.point(input::lparam_point(lparam));
		let mods = input::held().modifiers(Keymap::Pc);
		let bit = match button {
			MouseButton::Left => 1,
			MouseButton::Right => 2,
			MouseButton::Middle => 4,
		};
		if down {
			if self.buttons.get() == 0 {
				// SAFETY: captures the mouse for this thread's window.
				unsafe { SetCapture(self.hwnd()) };
			}
			self.buttons.set(self.buttons.get() | bit);
			let press =
				Press::next(self.last_press.get(), clock::now(), pos, button, self.multi_click());
			self.last_press.set(Some(press));
			self.pressing.set(button == MouseButton::Left);
			self.dispatch(Event::PointerDown { pos, button, clicks: press.clicks, mods });
			self.pressing.set(false);
		} else {
			let held = self.buttons.get();
			self.buttons.set(held & !bit);
			if held != 0 && held & !bit == 0 {
				// SAFETY: releases this thread's capture.
				unsafe { ReleaseCapture() };
			}
			self.dispatch(Event::PointerUp { pos, button, mods });
		}
	}

	/// The system's double-click time and distance (half the double-click
	/// rectangle), in seconds and points.
	fn multi_click(&self) -> MultiClick {
		// SAFETY: plain system queries.
		let (ms, width, height) = unsafe {
			(GetDoubleClickTime(), GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK))
		};
		MultiClick {
			interval: f64::from(ms) / 1000.0,
			slop:     f64::from(width.max(height)) / 2.0 / self.scale.get(),
		}
	}

	/// Wheel: [`Event::Scroll`] in DOM sign and points (Shift turns a
	/// vertical wheel horizontal), or [`Event::Magnify`] for Ctrl+wheel
	/// (touchpad pinches arrive that way).
	fn wheel(&self, horizontal: bool, wparam: WPARAM, lparam: LPARAM) {
		let (x, y) = input::lparam_point(lparam);
		let mut client = POINT { x, y };
		// SAFETY: converts a screen point for this window.
		unsafe { ScreenToClient(self.hwnd(), &mut client) };
		let pos = self.point((client.x, client.y));
		let notches = input::wheel_notches(wparam);
		let size = self.size.get();
		let (mut dx, mut dy) = if horizontal {
			(notches * input::wheel_step(true, size.width), 0.0)
		} else {
			(0.0, -notches * input::wheel_step(false, size.height))
		};
		let held = input::held();
		if held.shift && dx == 0.0 {
			(dx, dy) = (dy, 0.0);
		}
		let event = if held.ctrl {
			Event::Magnify { pos, delta: conventions::wheel_magnification(dy) }
		} else {
			Event::Scroll {
				pos,
				dx,
				dy,
				precise: false,
				phase: ScrollPhase::None,
				momentum: ScrollPhase::None,
				mods: held.modifiers(Keymap::Pc),
			}
		};
		self.dispatch(event);
	}

	/// Sets the cursor shape and applies it when the pointer is over (or
	/// captured by) the client area.
	pub fn set_cursor(&self, cursor: Cursor) {
		self.cursor.set(cursor);
		if self.tracking.get() || self.buttons.get() != 0 {
			self.apply_cursor();
		}
	}

	/// Shows the requested cursor. Windows has no zoom or hand-grab system
	/// cursors: zoom-in falls back to the arrow, grab and grabbing to the
	/// move cursor.
	fn apply_cursor(&self) {
		let name = match self.cursor.get() {
			Cursor::Arrow | Cursor::ZoomIn => IDC_ARROW,
			Cursor::Pointer => IDC_HAND,
			Cursor::Text => IDC_IBEAM,
			Cursor::Grab | Cursor::Grabbing => IDC_SIZEALL,
			Cursor::Crosshair => IDC_CROSS,
			Cursor::NotAllowed => IDC_NO,
		};
		// SAFETY: shared system cursor resources.
		unsafe { SetCursor(LoadCursorW(ptr::null_mut(), name)) };
	}

	/// Sets the tooltip text.
	pub fn set_tooltip(&self, text: Option<&str>) {
		let scale = self.scale.get();
		if let Some(tooltip) = self.tooltip.borrow_mut().as_mut() {
			tooltip.set(text, scale);
		}
	}

	/// Enables (`Some`, with the caret rect in view points) or disables text
	/// input and the IME.
	pub fn set_text_input(&self, caret: Option<Rect>) {
		let previous = self.caret.replace(caret);
		let hwnd = self.hwnd();
		match (previous, caret) {
			(None, Some(_)) => {
				ime::enable(hwnd, true);
				self.place_ime();
			},
			(Some(old), Some(new)) if old != new => self.place_ime(),
			(Some(_), None) => {
				self.high_surrogate.set(None);
				if self.marked.replace(false) {
					ime::cancel(hwnd);
				}
				ime::enable(hwnd, false);
			},
			_ => {},
		}
	}

	/// Places the IME windows at the caret.
	fn place_ime(&self) {
		let Some(caret) = self.caret.get() else {
			return;
		};
		let scale = self.scale.get();
		let px = |v: f64| (v * scale).round() as i32;
		ime::place(self.hwnd(), RECT {
			left:   px(caret.x),
			top:    px(caret.y),
			right:  px(caret.x + caret.width),
			bottom: px(caret.y + caret.height),
		});
	}

	/// `WM_IME_COMPOSITION`: committed text ends the composition and arrives
	/// as [`Event::Text`]; the ongoing composition as [`Event::Preedit`].
	fn composition(&self, flags: u32) {
		if self.caret.get().is_none() {
			return;
		}
		let update = ime::update(self.hwnd(), flags);
		if let Some(result) = update.result {
			self.end_composition();
			if !result.is_empty() {
				self.dispatch(Event::Text(result));
			}
		}
		match update.preedit {
			Some((text, _)) if text.is_empty() => self.end_composition(),
			Some((text, cursor)) => {
				self.marked.set(true);
				self.dispatch(Event::Preedit { text, cursor });
			},
			None => {},
		}
	}

	/// Reports the end of a non-empty composition.
	fn end_composition(&self) {
		if self.marked.replace(false) {
			self.dispatch(Event::Preedit { text: String::new(), cursor: None });
		}
	}

	/// Whether the window is in full screen.
	pub fn is_fullscreen(&self) -> bool {
		self.fullscreen.borrow().is_some()
	}

	/// F11: covers the monitor with a borderless window, or restores the
	/// windowed placement. [`Event::Fullscreen`] precedes the resize, like
	/// AppKit's `windowWillEnterFullScreen:`.
	fn toggle_fullscreen(&self) {
		let hwnd = self.hwnd();
		let restore = self.fullscreen.borrow_mut().take();
		if let Some(restore) = restore {
			self.dispatch(Event::Fullscreen(false));
			// SAFETY: restores this window's saved style and placement.
			unsafe {
				SetWindowLongPtrW(hwnd, GWL_STYLE, restore.style);
				SetWindowPlacement(hwnd, &restore.placement);
				SetWindowPos(
					hwnd,
					ptr::null_mut(),
					0,
					0,
					0,
					0,
					SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
				);
			}
			return;
		}
		// SAFETY: `WINDOWPLACEMENT` is plain data; all-zero is valid.
		let mut placement: WINDOWPLACEMENT = unsafe { mem::zeroed() };
		placement.length = mem::size_of::<WINDOWPLACEMENT>() as u32;
		// SAFETY: plain queries of this window; `placement` is sized.
		let style = unsafe {
			GetWindowPlacement(hwnd, &mut placement);
			GetWindowLongPtrW(hwnd, GWL_STYLE)
		};
		let monitor = monitor_rect(hwnd, false);
		self.fullscreen.replace(Some(Restore { style, placement }));
		self.dispatch(Event::Fullscreen(true));
		let windowed = WS_OVERLAPPEDWINDOW as isize;
		// SAFETY: restyles and resizes this window.
		unsafe {
			SetWindowLongPtrW(hwnd, GWL_STYLE, (style & !windowed) | WS_POPUP as isize);
			SetWindowPos(
				hwnd,
				HWND_TOP,
				monitor.left,
				monitor.top,
				monitor.right - monitor.left,
				monitor.bottom - monitor.top,
				SWP_NOOWNERZORDER | SWP_FRAMECHANGED,
			);
		}
	}

	/// Resizes the client area to `size` points (restoring a maximized
	/// window first; ignored in full screen).
	pub fn set_content_size(&self, size: Size) {
		if self.is_fullscreen() {
			return;
		}
		let hwnd = self.hwnd();
		let (width, height) = self.frame_size(size);
		// SAFETY: plain show-state and size changes of this window.
		unsafe {
			if IsZoomed(hwnd) != 0 {
				ShowWindow(hwnd, SW_RESTORE);
			}
			SetWindowPos(
				hwnd,
				ptr::null_mut(),
				0,
				0,
				width,
				height,
				SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
			);
		}
	}

	/// `WM_SETTINGCHANGE`: reports theme and animation-setting changes.
	fn settings_changed(&self) {
		let dark = dark_theme();
		if self.dark.replace(dark) != dark {
			set_dark_title_bar(self.hwnd(), dark);
			self.dispatch(Event::Appearance { dark });
		}
		let reduce = reduce_motion();
		if self.reduce_motion.replace(reduce) != reduce {
			self.dispatch(Event::ReduceMotion(reduce));
		}
	}
}

/// The rect of the monitor showing most of `hwnd`: its work area (without
/// the taskbar) or the whole monitor.
fn monitor_rect(hwnd: HWND, work: bool) -> RECT {
	// SAFETY: `MONITORINFO` is plain data; all-zero is valid.
	let mut info: MONITORINFO = unsafe { mem::zeroed() };
	info.cbSize = mem::size_of::<MONITORINFO>() as u32;
	// SAFETY: `info` is sized; the nearest monitor always exists.
	unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info) };
	if work { info.rcWork } else { info.rcMonitor }
}

/// Whether apps use the dark theme
/// (`HKCU\…\Themes\Personalize\AppsUseLightTheme` is 0).
fn dark_theme() -> bool {
	let mut light: u32 = 1;
	let mut size = mem::size_of::<u32>() as u32;
	// SAFETY: reads one DWORD into `light`, whose size is passed.
	let status = unsafe {
		RegGetValueW(
			HKEY_CURRENT_USER,
			w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
			w!("AppsUseLightTheme"),
			RRF_RT_REG_DWORD,
			ptr::null_mut(),
			(&raw mut light).cast::<c_void>(),
			&mut size,
		)
	};
	status == 0 && light == 0
}

/// Whether client-area animations are off, which Chrome reports as
/// `prefers-reduced-motion: reduce`.
fn reduce_motion() -> bool {
	let mut animate: BOOL = 1;
	// SAFETY: the action writes one `BOOL` to the pointer.
	unsafe {
		SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut animate).cast::<c_void>(), 0)
	};
	animate == 0
}

/// Draws the title bar dark or light (Windows 10 20H1 and later; ignored
/// before).
fn set_dark_title_bar(hwnd: HWND, dark: bool) {
	let value = BOOL::from(dark);
	// SAFETY: the attribute takes one `BOOL`, whose size is passed.
	unsafe {
		DwmSetWindowAttribute(
			hwnd,
			DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
			(&raw const value).cast::<c_void>(),
			mem::size_of::<BOOL>() as u32,
		)
	};
}
