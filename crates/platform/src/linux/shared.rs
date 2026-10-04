//! What every window of the process shares: the connection, the globals,
//! the seat's input state, the outputs, the waker other threads use, and
//! the event loop [`run`] drives until the last window closes.

use std::{
	cell::{Cell, OnceCell, RefCell},
	fs::File,
	io::{self, Write},
	os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
	rc::Rc,
	sync::Arc,
};

use parking_lot::Mutex;
use stencil_color::Rgba8;
use wayland_client::{
	Connection, EventQueue, QueueHandle,
	backend::WaylandError,
	globals::{GlobalList, registry_queue_init},
	protocol::{
		wl_buffer::WlBuffer,
		wl_compositor::WlCompositor,
		wl_data_device::WlDataDevice,
		wl_data_device_manager::WlDataDeviceManager,
		wl_keyboard::WlKeyboard,
		wl_output::WlOutput,
		wl_pointer::WlPointer,
		wl_seat::WlSeat,
		wl_shm::{self, WlShm},
		wl_subcompositor::WlSubcompositor,
		wl_touch::WlTouch,
	},
};
use wayland_protocols::{
	ext::background_effect::v1::client::ext_background_effect_manager_v1::ExtBackgroundEffectManagerV1,
	wp::{
		alpha_modifier::v1::client::wp_alpha_modifier_v1::WpAlphaModifierV1,
		cursor_shape::v1::client::{
			wp_cursor_shape_device_v1::WpCursorShapeDeviceV1,
			wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
		},
		fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
		idle_inhibit::zv1::client::zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1,
		linux_dmabuf::zv1::client::zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
		pointer_gestures::zv1::client::{
			zwp_pointer_gesture_pinch_v1::ZwpPointerGesturePinchV1,
			zwp_pointer_gesture_swipe_v1::ZwpPointerGestureSwipeV1,
			zwp_pointer_gestures_v1::ZwpPointerGesturesV1,
		},
		text_input::zv3::client::{
			zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
		},
		viewporter::client::wp_viewporter::WpViewporter,
	},
	xdg::{
		activation::v1::client::xdg_activation_v1::XdgActivationV1,
		decoration::zv1::client::zxdg_decoration_manager_v1::ZxdgDecorationManagerV1,
		shell::client::xdg_wm_base::XdgWmBase,
		system_bell::v1::client::xdg_system_bell_v1::XdgSystemBellV1,
		toplevel_icon::v1::client::{
			xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1,
			xdg_toplevel_icon_v1::XdgToplevelIconV1,
		},
	},
};

use super::{
	conn,
	cursor::Cursors,
	data::Data,
	desktop,
	dispatch::State,
	keyboard::Keyboard,
	now,
	web::glib::Glib,
	window::{self, Win},
};
use crate::{App, Event, Point, WindowOptions, app_identity, conventions::Held};

/// Largest app icon render handed to the compositor as a toplevel icon
/// (the 1024 px one would take 4 MiB of shared memory).
const TOPLEVEL_ICON_MAX: u32 = 512;

/// The globals the host binds once.
pub struct Globals {
	/// Surfaces.
	pub compositor:        WlCompositor,
	/// Subsurfaces (the client-side frame's shadow).
	pub subcompositor:     Option<WlSubcompositor>,
	/// Toplevel windows.
	pub wm_base:           XdgWmBase,
	/// Shared-memory buffers (cursor themes, drag icons, toplevel icons,
	/// window shadows).
	pub shm:               Option<WlShm>,
	/// The seat (the first one the compositor announces).
	pub seat:              Option<WlSeat>,
	/// The clipboard and drag and drop.
	pub data:              Option<WlDataDeviceManager>,
	/// Server-side decorations.
	pub decorations:       Option<ZxdgDecorationManagerV1>,
	/// Fractional scales.
	pub fractional:        Option<WpFractionalScaleManagerV1>,
	/// Surface scaling (fractional scales need it).
	pub viewporter:        Option<WpViewporter>,
	/// Named cursor shapes.
	pub cursor_shape:      Option<WpCursorShapeManagerV1>,
	/// Input methods.
	pub text_input:        Option<ZwpTextInputManagerV3>,
	/// Keeping the screen awake.
	pub idle_inhibit:      Option<ZwpIdleInhibitManagerV1>,
	/// Raising windows and asking for attention.
	pub activation:        Option<XdgActivationV1>,
	/// Touchpad pinches and swipes.
	pub gestures:          Option<ZwpPointerGesturesV1>,
	/// The system bell.
	pub bell:              Option<XdgSystemBellV1>,
	/// Window icons (`xdg_toplevel_icon_manager_v1`, staging).
	pub icons:             Option<XdgToplevelIconManagerV1>,
	/// Background blur (`ext_background_effect_manager_v1`, staging).
	pub background_effect: Option<ExtBackgroundEffectManagerV1>,
	/// GPU buffers (web pages' frames shown as the engine drew them).
	pub dmabuf:            Option<ZwpLinuxDmabufV1>,
	/// Surface opacity (translucent web pages, staging).
	pub alpha_modifier:    Option<WpAlphaModifierV1>,
}

/// The app's icon as an `xdg_toplevel_icon_v1`, made once and set on
/// every window.
struct ToplevelIcon {
	/// The icon.
	icon:     XdgToplevelIconV1,
	/// Its pixel data, which must outlive it.
	_buffers: Vec<WlBuffer>,
}

/// A connected output (monitor).
pub struct Output {
	/// Its global name, for removal.
	pub name:    u32,
	/// The output.
	pub proxy:   WlOutput,
	/// Position in the compositor's space (px).
	pub origin:  (i32, i32),
	/// Current mode size (px).
	pub size:    (i32, i32),
	/// Refresh rate (mHz); 0 when unknown.
	pub refresh: i32,
	/// Integer scale.
	pub scale:   i32,
}

/// Client-side key repeat of the key held last.
#[derive(Clone, Copy, Debug)]
pub struct Repeat {
	/// Its evdev code.
	pub code:     u32,
	/// The window it repeats in.
	pub window:   u64,
	/// When the next repeat is due (host clock).
	pub due:      f64,
	/// Seconds between repeats.
	pub interval: f64,
}

/// Scroll deltas of one pointer frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Axes {
	/// Horizontal travel (surface px, or wheel notches when `wheel`).
	pub dx:      f64,
	/// Vertical travel.
	pub dy:      f64,
	/// High-resolution wheel steps (120 per notch) arrived.
	pub steps:   (i32, i32),
	/// The source is a wheel (not a finger or knob).
	pub wheel:   bool,
	/// The source is a finger on a touchpad.
	pub finger:  bool,
	/// The fingers lifted (`axis_stop`).
	pub stopped: bool,
	/// Anything arrived this frame.
	pub any:     bool,
	/// The compositor's timestamp (ms) of its latest axis event.
	pub time:    Option<u32>,
}

/// A touch point down on a window.
#[derive(Clone, Copy, Debug)]
pub struct Touch {
	/// The compositor's id.
	pub id:      i32,
	/// The window it landed on.
	pub window:  u64,
	/// Last position.
	pub pos:     Point,
	/// The first finger down.
	pub primary: bool,
	/// The web view and strip it landed on (positions are the strip's).
	pub web:     Option<(crate::WebViewId, usize)>,
}

/// What the input method sent since its last `done`.
#[derive(Clone, Debug, Default)]
pub struct Ime {
	/// The new preedit and its cursor (byte offsets; negative: hidden).
	pub preedit: Option<(String, i32, i32)>,
	/// Text to insert.
	pub commit:  Option<String>,
}

/// The seat's devices and input state.
#[derive(Default)]
pub struct Seat {
	/// The pointer.
	pub pointer:        RefCell<Option<WlPointer>>,
	/// The keyboard.
	pub keyboard:       RefCell<Option<WlKeyboard>>,
	/// The touch screen.
	pub touch:          RefCell<Option<WlTouch>>,
	/// Cursor shapes for the pointer.
	pub shape:          RefCell<Option<WpCursorShapeDeviceV1>>,
	/// The input method.
	pub text:           RefCell<Option<ZwpTextInputV3>>,
	/// The input method's pending changes.
	pub ime:            RefCell<Ime>,
	/// Clipboard and drag and drop.
	pub device:         RefCell<Option<WlDataDevice>>,
	/// Touchpad pinches.
	pub pinch:          RefCell<Option<ZwpPointerGesturePinchV1>>,
	/// Touchpad swipes.
	pub swipe:          RefCell<Option<ZwpPointerGestureSwipeV1>>,
	/// The keymap and its state.
	pub xkb:            RefCell<Option<Keyboard>>,
	/// Modifiers held.
	pub held:           Cell<Held>,
	/// The window under the pointer.
	pub pointer_focus:  Cell<Option<u64>>,
	/// The window with keyboard focus.
	pub keyboard_focus: Cell<Option<u64>>,
	/// The window the input method is enabled on.
	pub text_focus:     Cell<Option<u64>>,
	/// Pointer position over its window.
	pub pointer_pos:    Cell<Point>,
	/// Serial of the pointer's `enter` (cursor changes need it).
	pub enter_serial:   Cell<u32>,
	/// Serial of the latest key press or button press (clipboard,
	/// activation).
	pub serial:         Cell<u32>,
	/// Serial of the latest button press (moves, resizes, drags).
	pub press_serial:   Cell<u32>,
	/// Mouse buttons held (bit per [`crate::MouseButton`]).
	pub buttons:        Cell<u8>,
	/// This pointer frame's scroll.
	pub axes:           Cell<Axes>,
	/// A touchpad scroll gesture is in progress (its next step continues it).
	pub scrolling:      Cell<bool>,
	/// Host time of the pointer frame being dispatched, when the compositor
	/// stamped it ([`crate::Host::event_time`]).
	pub event_time:     Cell<Option<f64>>,
	/// Characters per second and delay (ms) of key repeat.
	pub repeat_info:    Cell<(i32, i32)>,
	/// The repeating key.
	pub repeat:         Cell<Option<Repeat>>,
	/// Touch points down.
	pub touches:        RefCell<Vec<Touch>>,
	/// The pinch's cumulative scale so far.
	pub pinch_scale:    Cell<f64>,
	/// The pinch's cumulative rotation so far (degrees).
	pub pinch_rotation: Cell<f64>,
	/// Fingers of the swipe in progress (only three-finger swipes are
	/// reported).
	pub swipe_fingers:  Cell<u32>,
}

/// Appearance settings from the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Appearance {
	/// Dark color scheme preferred.
	pub dark:              bool,
	/// Animations disabled.
	pub reduce_motion:     bool,
	/// Higher contrast preferred by the settings portal.
	pub increase_contrast: bool,
	/// Accent color.
	pub accent:            Option<stencil_color::Rgba>,
}

/// Work other threads hand to the event loop.
#[derive(Debug)]
pub enum Message {
	/// [`Proxy::wake`](crate::Proxy::wake) of window `id`.
	Wake(u64),
	/// An event for window `id` (dialog answers, notification clicks).
	Event(u64, Event),
	/// The desktop's appearance settings changed.
	Appearance(Appearance),
	/// A second launch forwarded its command line.
	SecondInstance,
}

/// Wakes the event loop from any thread with [`Message`]s.
#[derive(Debug)]
pub struct Waker {
	/// An `eventfd` the loop polls.
	fd:      OwnedFd,
	/// Messages not yet delivered.
	pending: Mutex<Vec<Message>>,
}

impl Waker {
	/// A fresh `eventfd`.
	fn new() -> io::Result<Self> {
		// SAFETY: plain syscall; the result is checked.
		let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
		if fd < 0 {
			return Err(io::Error::last_os_error());
		}
		// SAFETY: `fd` is a new descriptor owned by nobody else.
		Ok(Self { fd: unsafe { OwnedFd::from_raw_fd(fd) }, pending: Mutex::new(Vec::new()) })
	}

	/// Queues `message` and wakes the loop. A window's wake already queued
	/// covers a new one: the app drains all of its pending work per wake, so
	/// a worker waking per item costs one wake per loop turn, not a backlog.
	pub fn send(&self, message: Message) {
		let mut pending = self.pending.lock();
		if let Message::Wake(id) = message
			&& pending
				.iter()
				.any(|queued| matches!(queued, Message::Wake(other) if *other == id))
		{
			return;
		}
		pending.push(message);
		drop(pending);
		let one = 1u64;
		// SAFETY: writes 8 bytes from `one` to the eventfd; a full counter
		// (never reached) would fail harmlessly.
		unsafe { libc::write(self.fd.as_raw_fd(), (&raw const one).cast(), 8) };
	}

	/// Resets the eventfd and takes the queued messages.
	fn take(&self) -> Vec<Message> {
		let mut count = 0u64;
		// SAFETY: reads 8 bytes into `count`; non-blocking.
		unsafe { libc::read(self.fd.as_raw_fd(), (&raw mut count).cast(), 8) };
		std::mem::take(&mut *self.pending.lock())
	}
}

/// Everything the windows share.
pub struct Shared {
	/// The connection.
	pub conn:       Connection,
	/// The queue every object dispatches on.
	pub qh:         QueueHandle<State>,
	/// Bound globals.
	pub globals:    Globals,
	/// Open windows, oldest first.
	pub windows:    RefCell<Vec<Rc<Win>>>,
	/// Connected outputs.
	pub outputs:    RefCell<Vec<Output>>,
	/// Input state.
	pub seat:       Seat,
	/// The clipboard and drag and drop.
	pub data:       Data,
	/// Pointer cursors.
	pub cursors:    Cursors,
	/// Cross-thread wakes and messages.
	pub waker:      Arc<Waker>,
	/// The desktop's appearance.
	pub appearance: Cell<Appearance>,
	/// The compositor blurs behind surfaces (`ext_background_effect_v1`'s
	/// blur capability).
	pub blur:       Cell<bool>,
	/// The app's toplevel icon, made with the first window.
	icon:           OnceCell<Option<ToplevelIcon>>,
	/// Id of the next window.
	next_window:    Cell<u64>,
	/// The app asked to quit.
	pub quitting:   Cell<bool>,
	/// The web engine's GLib main context, driven by the loop once a web
	/// view loaded an engine.
	pub glib:       Cell<Option<&'static Glib>>,
}

impl Shared {
	/// Binds the globals of `list`.
	fn new(conn: Connection, qh: QueueHandle<State>, list: &GlobalList) -> Result<Self, String> {
		let required = |what: &str, err| format!("the compositor lacks {what}: {err}");
		let globals = Globals {
			compositor:        list
				.bind(&qh, 4..=6, ())
				.map_err(|err| required("wl_compositor", err))?,
			subcompositor:     list.bind(&qh, 1..=1, ()).ok(),
			wm_base:           list
				.bind(&qh, 2..=6, ())
				.map_err(|err| required("xdg_wm_base", err))?,
			shm:               list.bind(&qh, 1..=1, ()).ok(),
			seat:              list.bind(&qh, 5..=9, ()).ok(),
			data:              list.bind(&qh, 3..=3, ()).ok(),
			decorations:       list.bind(&qh, 1..=1, ()).ok(),
			fractional:        list.bind(&qh, 1..=1, ()).ok(),
			viewporter:        list.bind(&qh, 1..=1, ()).ok(),
			cursor_shape:      list.bind(&qh, 1..=1, ()).ok(),
			text_input:        list.bind(&qh, 1..=1, ()).ok(),
			idle_inhibit:      list.bind(&qh, 1..=1, ()).ok(),
			activation:        list.bind(&qh, 1..=1, ()).ok(),
			gestures:          list.bind(&qh, 1..=1, ()).ok(),
			bell:              list.bind(&qh, 1..=1, ()).ok(),
			icons:             list.bind(&qh, 1..=1, ()).ok(),
			background_effect: list.bind(&qh, 1..=1, ()).ok(),
			dmabuf:            list.bind(&qh, 3..=3, ()).ok(),
			alpha_modifier:    list.bind(&qh, 1..=1, ()).ok(),
		};
		let waker =
			Waker::new().map_err(|err| format!("cannot create the event loop's waker: {err}"))?;
		let cursors = Cursors::new(&conn, globals.shm.clone());
		let shared = Self {
			conn,
			qh,
			globals,
			windows: RefCell::new(Vec::new()),
			outputs: RefCell::new(Vec::new()),
			seat: Seat::default(),
			data: Data::default(),
			cursors,
			waker: Arc::new(waker),
			appearance: Cell::new(Appearance::default()),
			blur: Cell::new(false),
			icon: OnceCell::new(),
			next_window: Cell::new(1),
			quitting: Cell::new(false),
			glib: Cell::new(None),
		};
		for global in list.contents().clone_list() {
			if global.interface == "wl_output" {
				shared.add_output(list.registry(), global.name, global.version);
			}
		}
		Ok(shared)
	}

	/// Binds output `name` (announced with `version`).
	pub fn add_output(
		&self,
		registry: &wayland_client::protocol::wl_registry::WlRegistry,
		name: u32,
		version: u32,
	) {
		let proxy: WlOutput = registry.bind(name, version.min(4), &self.qh, name);
		self.outputs.borrow_mut().push(Output {
			name,
			proxy,
			origin: (0, 0),
			size: (0, 0),
			refresh: 0,
			scale: 1,
		});
	}

	/// A `width` × `height` shared-memory buffer holding straight-alpha
	/// `pixels` (as premultiplied ARGB); `None` without `wl_shm` or when
	/// `pixels` falls short.
	pub fn shm_buffer(&self, width: u32, height: u32, pixels: &[Rgba8]) -> Option<WlBuffer> {
		let shm = self.globals.shm.as_ref()?;
		let count = width as usize * height as usize;
		let stride = width as usize * 4;
		let size = stride * height as usize;
		if count == 0 || pixels.len() < count {
			return None;
		}
		// SAFETY: the name is NUL-terminated; the result is checked.
		let fd = unsafe { libc::memfd_create(c"stencil-shm".as_ptr(), libc::MFD_CLOEXEC) };
		if fd < 0 {
			tracing::warn!(error = %io::Error::last_os_error(), "cannot create a shm memfd");
			return None;
		}
		// SAFETY: a new descriptor owned by nobody else.
		let fd = unsafe { OwnedFd::from_raw_fd(fd) };
		let mut bytes = Vec::with_capacity(size);
		for pixel in &pixels[..count] {
			let [r, g, b, a] = pixel.0;
			let premul = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
			bytes.extend_from_slice(&[premul(b), premul(g), premul(r), a]);
		}
		let mut file = File::from(fd);
		if let Err(err) = file.write_all(&bytes) {
			tracing::warn!(error = %err, "cannot fill a shm buffer");
			return None;
		}
		let pool = shm.create_pool(file.as_fd(), size as i32, &self.qh, ());
		let buffer = pool.create_buffer(
			0,
			width as i32,
			height as i32,
			stride as i32,
			wl_shm::Format::Argb8888,
			&self.qh,
			(),
		);
		pool.destroy();
		Some(buffer)
	}

	/// The app's icon for toplevels: named after the app id (the themed
	/// icon `register_associations` installs) with the app's square PNG
	/// renders up to [`TOPLEVEL_ICON_MAX`] as pixel data. `None` when the
	/// compositor lacks `xdg_toplevel_icon_manager_v1` or the app has no
	/// icon; docks then match windows by app id to the desktop entry.
	pub fn toplevel_icon(&self) -> Option<&XdgToplevelIconV1> {
		self
			.icon
			.get_or_init(|| {
				let manager = self.globals.icons.as_ref()?;
				let app = app_identity();
				let art = app.icon?;
				let icon = manager.create_icon(&self.qh, ());
				icon.set_name(app.id.clone());
				let buffers = art
					.png
					.iter()
					.filter(|&&(px, _)| px <= TOPLEVEL_ICON_MAX)
					.filter_map(|&(_, png)| {
						let image = stencil_image::decode(
							stencil_image::Format::Png,
							png,
							stencil_image::Limits::NONE,
						)
						.ok()?;
						if image.width != image.height {
							return None;
						}
						let buffer = self.shm_buffer(image.width, image.height, &image.pixels)?;
						icon.add_buffer(&buffer, 1);
						Some(buffer)
					})
					.collect();
				Some(ToplevelIcon { icon, _buffers: buffers })
			})
			.as_ref()
			.map(|icon| &icon.icon)
	}

	/// A fresh window id.
	pub fn next_id(&self) -> u64 {
		let id = self.next_window.get();
		self.next_window.set(id + 1);
		id
	}

	/// Window `id`, if open.
	pub fn window(&self, id: u64) -> Option<Rc<Win>> {
		self.windows.borrow().iter().find(|w| w.id == id).cloned()
	}

	/// The open windows (a snapshot: callbacks may open or close windows).
	pub fn all_windows(&self) -> Vec<Rc<Win>> {
		self.windows.borrow().clone()
	}

	/// The window with keyboard focus, else the first one.
	pub fn key_window(&self) -> Option<Rc<Win>> {
		self
			.seat
			.keyboard_focus
			.get()
			.and_then(|id| self.window(id))
			.or_else(|| self.windows.borrow().first().cloned())
	}

	/// Seconds between display refreshes of the outputs `win` is on (the
	/// fastest), 1/60 when unknown.
	pub fn refresh_period(&self, outputs: &[WlOutput]) -> f64 {
		let fastest = self
			.outputs
			.borrow()
			.iter()
			.filter(|o| outputs.is_empty() || outputs.contains(&o.proxy))
			.map(|o| o.refresh)
			.max()
			.unwrap_or(0);
		if fastest > 0 {
			1000.0 / f64::from(fastest)
		} else {
			1.0 / 60.0
		}
	}

	/// Delivers a message from another thread.
	fn deliver(&self, message: Message) {
		match message {
			Message::Wake(id) => {
				if let Some(win) = self.window(id) {
					win.wake();
				}
			},
			Message::Event(id, event) => {
				if let Some(win) = self.window(id) {
					win.dispatch(event);
				}
			},
			Message::Appearance(appearance) => self.set_appearance(appearance),
			Message::SecondInstance => {
				for launch in crate::instance::take() {
					if let Some(win) = self.key_window() {
						win.dispatch(Event::SecondInstance { args: launch.args, cwd: launch.cwd });
					}
				}
			},
		}
	}

	/// Records the desktop's new appearance and tells every window what
	/// changed.
	fn set_appearance(&self, appearance: Appearance) {
		let old = self.appearance.replace(appearance);
		let mut events = Vec::new();
		if old.dark != appearance.dark {
			events.push(Event::Appearance { dark: appearance.dark });
		}
		if old.reduce_motion != appearance.reduce_motion {
			events.push(Event::ReduceMotion(appearance.reduce_motion));
		}
		if old.increase_contrast != appearance.increase_contrast {
			events.push(Event::IncreaseContrast(appearance.increase_contrast));
		}
		if old.accent != appearance.accent
			&& let Some(accent) = appearance.accent
		{
			events.push(Event::AccentColor(accent));
		}
		for win in self.all_windows() {
			for event in &events {
				win.dispatch(event.clone());
			}
		}
	}

	/// Due timers, frames and key repeats.
	fn service(&self) {
		let now = now();
		for win in self.all_windows() {
			win.service(now);
		}
		while let Some(repeat) = self.seat.repeat.get().filter(|r| r.due <= now) {
			self
				.seat
				.repeat
				.set(Some(Repeat { due: repeat.due + repeat.interval, ..repeat }));
			match self.window(repeat.window) {
				Some(win) => win.key(repeat.code, true, true),
				None => self.seat.repeat.set(None),
			}
		}
	}

	/// Milliseconds the loop may sleep (`-1`: until something arrives).
	fn timeout(&self) -> i32 {
		let now = now();
		let mut due = self.seat.repeat.get().map(|r| r.due);
		for win in self.windows.borrow().iter() {
			if let Some(at) = win.due() {
				due = Some(due.map_or(at, |d: f64| d.min(at)));
			}
		}
		due.map_or(-1, |at| ((at - now) * 1000.0).ceil().clamp(0.0, f64::from(i32::MAX)) as i32)
	}

	/// Runs the loop until the last window closed or the app quit.
	fn run_loop(&self, queue: &mut EventQueue<State>, state: &mut State) -> ! {
		let mut fds = Vec::new();
		loop {
			let span = tracing::trace_span!("dispatch").entered();
			if let Err(err) = queue.dispatch_pending(state) {
				fail(&format!("Wayland dispatch failed: {err}"));
			}
			for win in self.all_windows() {
				win.apply_configure();
			}
			self.service();
			drop(span);
			if self.windows.borrow().is_empty() || self.quitting.get() {
				break;
			}
			match self.conn.flush() {
				Err(WaylandError::Io(err)) if err.kind() != io::ErrorKind::WouldBlock => {
					fail(&format!("the Wayland connection broke: {err}"));
				},
				Err(WaylandError::Protocol(err)) => fail(&format!("Wayland protocol error: {err}")),
				_ => {},
			}
			let Some(guard) = queue.prepare_read() else {
				continue;
			};
			fds.clear();
			fds.extend_from_slice(&[
				libc::pollfd {
					fd:      guard.connection_fd().as_raw_fd(),
					events:  libc::POLLIN,
					revents: 0,
				},
				libc::pollfd {
					fd:      self.waker.fd.as_fd().as_raw_fd(),
					events:  libc::POLLIN,
					revents: 0,
				},
			]);
			let mut timeout = self.timeout();
			let glib = self.glib.get();
			if let Some(glib) = glib {
				let wait = glib.prepare(&mut fds);
				if wait >= 0 && (timeout < 0 || wait < timeout) {
					timeout = wait;
				}
			}
			// SAFETY: `fds` holds `fds.len()` initialized entries.
			let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
			if ready > 0 && fds[0].revents != 0 {
				match guard.read() {
					Err(WaylandError::Io(err)) if err.kind() != io::ErrorKind::WouldBlock => {
						fail(&format!("the Wayland connection broke: {err}"));
					},
					Err(WaylandError::Protocol(err)) => fail(&format!("Wayland protocol error: {err}")),
					_ => {},
				}
			} else {
				drop(guard);
			}
			if ready > 0 && fds[1].revents != 0 {
				for message in self.waker.take() {
					self.deliver(message);
				}
			}
			if let Some(glib) = glib {
				glib.dispatch(&fds[2..]);
			}
		}
		tracing::info!(quitting = self.quitting.get(), "event loop ended");
		for win in self.all_windows() {
			win.destroy();
		}
		let _ = self.conn.flush();
		std::process::exit(0)
	}
}

/// Reports a fatal host error and exits.
fn fail(message: &str) -> ! {
	tracing::error!("{message}");
	std::process::exit(1)
}

/// See [`crate::run`].
pub fn run(options: &WindowOptions, app: Box<dyn App>) -> ! {
	tracing::info!("app launched");
	let conn = conn::connection().unwrap_or_else(|err| fail(&err.to_string()));
	tracing::info!("compositor connection established");
	let (list, mut queue) = registry_queue_init::<State>(&conn)
		.unwrap_or_else(|err| fail(&format!("cannot read the Wayland globals: {err}")));
	let shared = Rc::new(Shared::new(conn, queue.handle(), &list).unwrap_or_else(|err| fail(&err)));
	let mut state = State { shared: Rc::clone(&shared) };
	// Seat capabilities, keymap, outputs' modes and scales before the first
	// window: its first configure then has what it needs.
	if let Err(err) = queue.roundtrip(&mut state) {
		fail(&format!("Wayland roundtrip failed: {err}"));
	}
	desktop::watch_appearance(&shared);
	let waker = Arc::clone(&shared.waker);
	crate::instance::set_waker(Box::new(move || waker.send(Message::SecondInstance)));
	window::open(&shared, options, app);
	shared.run_loop(&mut queue, &mut state)
}
