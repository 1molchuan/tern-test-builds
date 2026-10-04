//! One `xdg_toplevel` window and the app driving it: configures, scales,
//! frame pacing on the compositor's frame callbacks, and the translation of
//! the seat's input into [`Event`]s for the app.

use std::{
	cell::{Cell, RefCell},
	mem,
	rc::Rc,
};

use wayland_client::protocol::{wl_output::WlOutput, wl_surface::WlSurface};
use wayland_protocols::{
	ext::background_effect::v1::client::ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
	wp::{
		fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1,
		idle_inhibit::zv1::client::zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
		viewporter::client::wp_viewport::WpViewport,
	},
	xdg::{
		decoration::zv1::client::zxdg_toplevel_decoration_v1::{self, ZxdgToplevelDecorationV1},
		shell::client::{
			xdg_surface::XdgSurface,
			xdg_toplevel::{ResizeEdge, XdgToplevel},
		},
	},
};

use super::{
	event_time,
	frame::{self, Frame, Look},
	host::Host,
	now,
	shared::{Axes, Shared, Touch},
	web::WebViews,
};
use crate::{
	App, Backdrop, Chrome, Cursor, Decorations, EditCommand, Event, FrameTime, KeepAwake, Key, Menu,
	MouseButton, Point, Pointer, PointerKind, Rect, Role, ScrollPhase, Size, WindowOptions,
	app_identity,
	conventions::{self, Binding, Held, Keymap, MultiClick, Press, TextInput},
	input::vk,
	menu::{Command, Entry, Target, find_accelerator, resolve},
};

/// GTK's default double-click time and distance.
const MULTI_CLICK: MultiClick = MultiClick { interval: 0.4, slop: 5.0 };
/// Points one wheel notch scrolls (Chromium's Linux wheel step).
const NOTCH: f64 = 53.0;
/// Width of the resize band inside the edges of a window without a
/// client-side frame (frameless, tiled), in points.
const RESIZE_BAND: f64 = 6.0;
/// Evdev codes of the mouse buttons (`BTN_LEFT`, `BTN_RIGHT`, `BTN_MIDDLE`,
/// `BTN_SIDE`, `BTN_EXTRA`) and their held bits (DOM `buttons`).
const BUTTONS: [(u32, MouseButton, u8); 5] = [
	(0x110, MouseButton::Left, 1),
	(0x111, MouseButton::Right, 2),
	(0x112, MouseButton::Middle, 4),
	(0x113, MouseButton::Back, 8),
	(0x114, MouseButton::Forward, 16),
];
/// Pointer ids of touch points start above the mouse's (1).
const TOUCH_IDS: u32 = 2;
/// How long a frame callback may stay outstanding before it counts as lost
/// (a frame that presented nothing on an unmapped surface): hidden windows
/// that want frames get one this often.
const CALLBACK_TIMEOUT: f64 = 1.0;

/// The app together with the host handle it is called with.
struct Client {
	/// The application.
	app:  Box<dyn App>,
	/// The handle passed to every callback.
	host: Host,
}

/// Work that arrived while the app was already being called.
enum Queued {
	/// An event to deliver.
	Event(Event),
	/// A resize (+ synchronous frame) to run.
	Resize,
	/// A [`Proxy::wake`](crate::Proxy::wake) to deliver.
	Wake,
	/// Close the window.
	Close,
	/// End a context menu the app drew ([`Win::end_menu`]).
	Menu(Option<Command>),
}

/// `xdg_toplevel` states of the last configure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct States {
	/// Maximized.
	pub maximized:  bool,
	/// Full screen.
	pub fullscreen: bool,
	/// Being resized interactively.
	pub resizing:   bool,
	/// Active (focused): its frame casts the stronger shadow.
	pub activated:  bool,
	/// Tiled against some edge (size is the compositor's).
	pub tiled:      bool,
	/// Hidden from view (suspended).
	pub suspended:  bool,
}

impl States {
	/// Decodes the `states` array of `xdg_toplevel.configure`.
	fn parse(raw: &[u8]) -> Self {
		let mut states = Self::default();
		for chunk in raw.chunks_exact(4) {
			match u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) {
				1 => states.maximized = true,
				2 => states.fullscreen = true,
				3 => states.resizing = true,
				4 => states.activated = true,
				5..=8 => states.tiled = true,
				9 => states.suspended = true,
				_ => {},
			}
		}
		states
	}

	/// The compositor dictates the size.
	const fn constrained(self) -> bool {
		self.maximized || self.fullscreen || self.tiled
	}
}

/// A window and its app.
pub struct Win {
	/// Process-unique id (the user data of its protocol objects).
	pub id:       u64,
	/// What all windows share.
	pub shared:   Rc<Shared>,
	/// The surface the GPU presents to.
	pub surface:  WlSurface,
	/// Its `xdg_surface` role.
	xdg:          XdgSurface,
	/// Its toplevel.
	pub toplevel: XdgToplevel,
	/// Decoration negotiation (`None` for [`Chrome::None`] windows and
	/// compositors without `xdg-decoration`).
	decoration:   Option<ZxdgToplevelDecorationV1>,
	/// The decorations last asked of the compositor.
	asked:        Cell<Decorations>,
	/// The shadow and outer resize handles while decorations are the
	/// client's (`None` for [`Chrome::None`] windows and without
	/// subsurfaces or shared memory).
	frame:        Option<Frame>,
	/// Background blur behind a window with a material.
	effect:       Option<ExtBackgroundEffectSurfaceV1>,
	/// What the window shows behind its content.
	backdrop:     Cell<Backdrop>,
	/// The blur region last sent (`None`: none).
	blurred:      RefCell<Option<Vec<[i32; 4]>>>,
	/// The window geometry last set.
	geometry:     Cell<Option<(i32, i32)>>,
	/// The user may resize the window.
	resizable:    bool,
	/// Fractional scale notifications.
	fractional:   Option<WpFractionalScaleV1>,
	/// Buffer-to-surface scaling (with `fractional`).
	viewport:     Option<WpViewport>,
	/// The app; `None` before attach and while a callback runs.
	client:       RefCell<Option<Client>>,
	/// The app is attached and the window not closed.
	attached:     Cell<bool>,
	/// Work that arrived during a callback.
	queued:       RefCell<Vec<Queued>>,
	/// Content size in points.
	pub size:     Cell<Size>,
	/// The size asked for until the compositor dictates one.
	wanted:       Cell<Size>,
	/// Minimum content size.
	min_size:     Size,
	/// The toplevel configure waiting for its `xdg_surface.configure`.
	pending:      Cell<(i32, i32, States)>,
	/// The serial of the latest `xdg_surface.configure`, acknowledged and
	/// applied once the events read with it are dispatched.
	unacked:      Cell<Option<u32>>,
	/// The first configure arrived: buffers may be attached.
	configured:   Cell<bool>,
	/// States in effect.
	pub states:   Cell<States>,
	/// The compositor draws the title bar and borders.
	decorated:    Cell<bool>,
	/// Size and scale last delivered to [`App::resized`].
	delivered:    Cell<Option<(Size, f64)>>,
	/// The compositor's fractional scale.
	fraction:     Cell<Option<f64>>,
	/// The compositor's preferred integer scale (`wl_surface` v6).
	preferred:    Cell<Option<i32>>,
	/// Outputs the surface is on.
	outputs:      RefCell<Vec<WlOutput>>,
	/// The app asked for a frame.
	frame_wanted: Cell<bool>,
	/// Frame callbacks in flight; no frame runs until they arrive.
	callbacks:    Cell<u32>,
	/// When the latest frame callback was requested.
	requested:    Cell<f64>,
	/// When a `request_frame_after` timer is due.
	deadline:     Cell<Option<f64>>,
	/// Caret rect of the focused text field; `Some` enables text input.
	pub caret:    Cell<Option<Rect>>,
	/// An input method or compose preedit is shown.
	composing:    Cell<bool>,
	/// The cursor the app asked for.
	pub cursor:   Cell<Cursor>,
	/// The resize edge under the pointer.
	edge:         Cell<Option<ResizeEdge>>,
	/// The frame strip the pointer is over (`None`: the content).
	on_frame:     Cell<Option<usize>>,
	/// Previous press, for click counting.
	last_press:   Cell<Option<Press>>,
	/// Previous tap, for tap counting.
	last_tap:     Cell<Option<Press>>,
	/// A pointer press is being dispatched (drags and moves may start).
	pub pressing: Cell<bool>,
	/// The resolved window menu, for its accelerators.
	menu:         RefCell<Vec<Entry>>,
	/// The app's name (the first title) for role labels.
	app_name:     String,
	/// Keeps the screen awake.
	inhibitor:    RefCell<Option<ZwpIdleInhibitorV1>>,
	/// Its web views.
	pub webviews: WebViews,
	/// The app's frame is running (its commit follows).
	framing:      Cell<bool>,
}

/// Opens a window with `options` driven by `app`: its `attached` runs
/// before this returns, its first `resized` and `frame` with the
/// compositor's first configure.
pub fn open(shared: &Rc<Shared>, options: &WindowOptions, app: Box<dyn App>) -> Rc<Win> {
	let id = shared.next_id();
	let qh = &shared.qh;
	let globals = &shared.globals;
	let surface = globals.compositor.create_surface(qh, id);
	let xdg = globals.wm_base.get_xdg_surface(&surface, qh, id);
	let toplevel = xdg.get_toplevel(qh, id);
	toplevel.set_title(options.title.clone());
	toplevel.set_app_id(app_identity().id.clone());
	if let (Some(manager), Some(icon)) = (&globals.icons, shared.toplevel_icon()) {
		manager.set_icon(&toplevel, Some(icon));
	}
	let points = |v: f64| v.round().max(0.0) as i32;
	toplevel.set_min_size(points(options.min_size.width), points(options.min_size.height));
	if !options.resizable {
		toplevel.set_min_size(points(options.size.width), points(options.size.height));
		toplevel.set_max_size(points(options.size.width), points(options.size.height));
	}
	// Integrated chrome asks for server-side decorations, client chrome for
	// client-side ones (`Host::request_decorations` changes it later); the
	// compositor decides (sway keeps tiled windows server-side).
	let asked = if options.chrome == Chrome::Integrated {
		Decorations::Server
	} else {
		Decorations::Client
	};
	let decoration = globals
		.decorations
		.as_ref()
		.filter(|_| options.chrome != Chrome::None)
		.map(|manager| {
			let decoration = manager.get_toplevel_decoration(&toplevel, qh, id);
			decoration.set_mode(mode_of(asked));
			decoration
		});
	let frame = (options.chrome != Chrome::None)
		.then(|| Frame::new(shared, &surface, id))
		.flatten();
	let effect = options
		.material
		.and(globals.background_effect.as_ref())
		.map(|manager| manager.get_background_effect(&surface, qh, ()));
	let (fractional, viewport) = match (&globals.fractional, &globals.viewporter) {
		(Some(fractional), Some(viewporter)) => (
			Some(fractional.get_fractional_scale(&surface, qh, id)),
			Some(viewporter.get_viewport(&surface, qh, ())),
		),
		_ => (None, None),
	};
	surface.commit();
	let win = Rc::new(Win {
		id,
		shared: Rc::clone(shared),
		surface,
		xdg,
		toplevel,
		decoration,
		asked: Cell::new(asked),
		frame,
		effect,
		backdrop: Cell::new(Backdrop::Material),
		blurred: RefCell::new(None),
		geometry: Cell::new(None),
		resizable: options.resizable,
		fractional,
		viewport,
		client: RefCell::new(None),
		attached: Cell::new(false),
		queued: RefCell::new(Vec::new()),
		size: Cell::new(options.size),
		wanted: Cell::new(options.size),
		min_size: options.min_size,
		pending: Cell::new((0, 0, States::default())),
		unacked: Cell::new(None),
		configured: Cell::new(false),
		states: Cell::new(States::default()),
		decorated: Cell::new(false),
		delivered: Cell::new(None),
		fraction: Cell::new(None),
		preferred: Cell::new(None),
		outputs: RefCell::new(Vec::new()),
		frame_wanted: Cell::new(false),
		callbacks: Cell::new(0),
		requested: Cell::new(0.0),
		deadline: Cell::new(None),
		caret: Cell::new(None),
		composing: Cell::new(false),
		cursor: Cell::new(Cursor::Arrow),
		edge: Cell::new(None),
		on_frame: Cell::new(None),
		last_press: Cell::new(None),
		last_tap: Cell::new(None),
		pressing: Cell::new(false),
		menu: RefCell::new(Vec::new()),
		app_name: options.title.clone(),
		inhibitor: RefCell::new(None),
		webviews: WebViews::default(),
		framing: Cell::new(false),
	});
	shared.windows.borrow_mut().push(Rc::clone(&win));
	let host = Host::new(Rc::clone(&win));
	win.client.replace(Some(Client { app, host }));
	win.attached.set(true);
	win.with_client(|app, host| app.attached(host));
	tracing::info!(
		id = win.id,
		width = options.size.width,
		height = options.size.height,
		scale = win.scale(),
		"window created"
	);
	win
}

/// The `xdg-decoration` mode that asks for `decorations`.
const fn mode_of(decorations: Decorations) -> zxdg_toplevel_decoration_v1::Mode {
	match decorations {
		Decorations::Server => zxdg_toplevel_decoration_v1::Mode::ServerSide,
		Decorations::Client => zxdg_toplevel_decoration_v1::Mode::ClientSide,
	}
}

impl Win {
	// ------------------------------------------------------------ callbacks

	/// Delivers an event to the app (queued when a callback is running);
	/// returns whether it was consumed. A drag out the app requested while
	/// handling it starts afterwards.
	pub fn dispatch(&self, event: Event) -> bool {
		if !self.attached.get() {
			return false;
		}
		let taken = self.client.borrow_mut().take();
		let Some(mut client) = taken else {
			self.queued.borrow_mut().push(Queued::Event(event));
			return false;
		};
		self.shared.data.answering(&event);
		let consumed = client.app.event(&mut client.host, event);
		self.shared.data.answered(self);
		self.restore_client(client);
		self.shared.data.start_pending_drag(self);
		consumed
	}

	/// Runs `f` with the app and host, then the work queued meanwhile.
	/// `None` when a callback is already running.
	fn with_client<R>(&self, f: impl FnOnce(&mut dyn App, &mut Host) -> R) -> Option<R> {
		let mut client = self.client.borrow_mut().take()?;
		let result = f(client.app.as_mut(), &mut client.host);
		self.restore_client(client);
		Some(result)
	}

	/// Puts the client back and drains queued work.
	fn restore_client(&self, client: Client) {
		self.client.replace(Some(client));
		loop {
			let queued = mem::take(&mut *self.queued.borrow_mut());
			if queued.is_empty() {
				break;
			}
			for work in queued {
				match work {
					Queued::Event(event) => {
						self.dispatch(event);
					},
					Queued::Resize => self.notify_resize(),
					Queued::Wake => self.wake(),
					Queued::Close => self.destroy(),
					Queued::Menu(chosen) => self.end_menu(chosen),
				}
			}
		}
	}

	/// Delivers `event` after the current callback returns.
	pub fn post(&self, event: Event) {
		if self.client.borrow().is_some() {
			self.dispatch(event);
		} else {
			self.queued.borrow_mut().push(Queued::Event(event));
		}
	}

	/// Whether the window is open (its app attached).
	pub fn is_open(&self) -> bool {
		self.attached.get()
	}

	/// Delivers a [`Proxy::wake`](crate::Proxy::wake).
	pub fn wake(&self) {
		if self.attached.get() && self.with_client(|app, host| app.wake(host)).is_none() {
			self.queued.borrow_mut().push(Queued::Wake);
		}
	}

	// ------------------------------------------------------------ lifetime

	/// The user asked to close the window: the app may keep it
	/// ([`Event::CloseRequested`]); otherwise it closes.
	pub fn request_close(&self) {
		if !self.dispatch(Event::CloseRequested) {
			self.close();
		}
	}

	/// Closes the window once no callback of its app is running.
	pub fn close(&self) {
		if self.client.borrow().is_none() && self.attached.get() {
			self.queued.borrow_mut().push(Queued::Close);
		} else {
			self.destroy();
		}
	}

	/// Drops the app (and with it the GPU surface), then the protocol
	/// objects, and forgets the window.
	pub fn destroy(&self) {
		if !self.attached.replace(false) {
			return;
		}
		drop(self.client.borrow_mut().take());
		self.queued.borrow_mut().clear();
		self.unacked.set(None);
		self.webviews.close_all();
		if let Some(inhibitor) = self.inhibitor.borrow_mut().take() {
			inhibitor.destroy();
		}
		if let Some(viewport) = &self.viewport {
			viewport.destroy();
		}
		if let Some(fractional) = &self.fractional {
			fractional.destroy();
		}
		if let Some(effect) = &self.effect {
			effect.destroy();
		}
		if let Some(frame) = &self.frame {
			frame.destroy();
		}
		if let Some(decoration) = &self.decoration {
			decoration.destroy();
		}
		self.toplevel.destroy();
		self.xdg.destroy();
		self.surface.destroy();
		let seat = &self.shared.seat;
		for focus in [&seat.pointer_focus, &seat.keyboard_focus, &seat.text_focus] {
			if focus.get() == Some(self.id) {
				focus.set(None);
			}
		}
		if seat.repeat.get().is_some_and(|r| r.window == self.id) {
			seat.repeat.set(None);
		}
		seat.touches.borrow_mut().retain(|t| t.window != self.id);
		self.shared.windows.borrow_mut().retain(|w| w.id != self.id);
		tracing::info!(id = self.id, remaining = self.shared.windows.borrow().len(), "window closed");
	}

	// --------------------------------------------------------- configure

	/// `xdg_toplevel.configure`: remembered until the surface's configure.
	pub fn toplevel_configure(&self, width: i32, height: i32, states: &[u8]) {
		self.pending.set((width, height, States::parse(states)));
	}

	/// `xdg_surface.configure`: waits for [`Self::apply_configure`].
	pub fn surface_configure(&self, serial: u32) {
		self.unacked.set(Some(serial));
	}

	/// Acknowledges and applies the latest configure, if one arrived since
	/// the last call. The loop calls it once the events read together are
	/// dispatched: of the configures an interactive resize streams in
	/// meanwhile, only the latest is rendered (xdg-shell lets a client skip
	/// to it), so the window keeps up with the pointer instead of rendering
	/// each intermediate size in turn.
	pub fn apply_configure(&self) {
		if let Some(serial) = self.unacked.take() {
			self.xdg.ack_configure(serial);
			self.configure();
		}
	}

	/// Applies the acknowledged configure's size and states, delivering
	/// resizes and full-screen changes.
	fn configure(&self) {
		let (width, height, states) = self.pending.get();
		let was = self.states.replace(states);
		let size = if width > 0 && height > 0 {
			let size = Size { width: f64::from(width), height: f64::from(height) };
			if states.constrained() {
				size
			} else {
				Size {
					width:  size.width.max(self.min_size.width),
					height: size.height.max(self.min_size.height),
				}
			}
		} else {
			self.wanted.get()
		};
		if !states.constrained() {
			self.wanted.set(size);
		}
		self.size.set(size);
		let first = !self.configured.replace(true);
		if was.fullscreen != states.fullscreen {
			self.dispatch(Event::Fullscreen(states.fullscreen));
		}
		if first || was.suspended != states.suspended {
			self.frame_wanted.set(true);
		}
		if self.sync_frame() {
			self.frame_wanted.set(true);
		}
		self.notify_resize();
	}

	/// Whether the window shows its client-side frame: decorations are the
	/// client's, the chrome is not [`Chrome::None`], and the window floats
	/// (not maximized, full screen or tiled).
	const fn framed(&self) -> bool {
		let states = self.states.get();
		self.frame.is_some()
			&& !self.decorated.get()
			&& !states.maximized
			&& !states.fullscreen
			&& !states.tiled
	}

	/// The corner radius of the window in points: [`frame::RADIUS`] while
	/// [`framed`](Self::framed), else 0 (square).
	pub fn radius(&self) -> f64 {
		if self.framed() { frame::RADIUS } else { 0.0 }
	}

	/// Brings the window geometry (the content, without the shadow), the
	/// client-side frame and the blur region in line with the size, scale
	/// and states. Returns whether anything changed; the changes apply with
	/// the surface's next commit.
	fn sync_frame(&self) -> bool {
		let size = self.size.get();
		let (width, height) = (size.width.round() as i32, size.height.round() as i32);
		if width <= 0 || height <= 0 {
			return false;
		}
		let resized = self.geometry.replace(Some((width, height))) != Some((width, height));
		if resized {
			self.xdg.set_window_geometry(0, 0, width, height);
		}
		let mut changed = resized;
		if let Some(frame) = &self.frame {
			let look = self.framed().then(|| Look {
				size:      (width, height),
				scale:     self.scale(),
				active:    self.states.get().activated,
				resizable: self.resizable,
			});
			changed |= frame.sync(&self.shared, look);
		}
		self.sync_blur() || changed
	}

	/// Sends the blur region the backdrop asks for when it changed: the
	/// window (its rounded corners carved out) unless the backdrop is
	/// `Blur(0)`. Nothing without the background-effect object or the
	/// compositor's blur capability. Returns whether a request went out.
	fn sync_blur(&self) -> bool {
		let Some(effect) = &self.effect else {
			return false;
		};
		if !self.shared.blur.get() || !self.configured.get() {
			return false;
		}
		let size = self.size.get();
		let slices = (self.backdrop.get() != Backdrop::Blur(0)).then(|| {
			frame::rounded_slices(
				size.width.round() as i32,
				size.height.round() as i32,
				self.radius().round() as i32,
			)
		});
		let mut blurred = self.blurred.borrow_mut();
		if *blurred == slices {
			return false;
		}
		match &slices {
			Some(slices) => {
				let region = self
					.shared
					.globals
					.compositor
					.create_region(&self.shared.qh, ());
				for &[x, y, width, height] in slices {
					region.add(x, y, width, height);
				}
				effect.set_blur_region(Some(&region));
				region.destroy();
			},
			None => effect.set_blur_region(None),
		}
		*blurred = slices;
		true
	}

	/// Sets what the window shows behind its content: blur for
	/// [`Backdrop::Material`] and `Blur(r > 0)`, none for `Blur(0)`.
	pub fn set_backdrop(&self, backdrop: Backdrop) {
		self.backdrop.set(backdrop);
		if self.sync_blur() {
			self.frame_wanted.set(true);
		}
	}

	/// The compositor's blur capability came or went: the region is sent
	/// afresh (the compositor forgets it while it cannot blur).
	pub fn blur_changed(&self) {
		self.blurred.replace(None);
		if self.sync_blur() {
			self.frame_wanted.set(true);
		}
	}

	/// Asks the compositor for `decorations` unless they were the last
	/// asked for; its choice arrives as a decoration configure
	/// ([`Self::set_decorated`]).
	pub fn request_decorations(&self, decorations: Decorations) {
		if let Some(decoration) = &self.decoration
			&& self.asked.replace(decorations) != decorations
		{
			tracing::debug!(id = self.id, ?decorations, "decorations requested");
			decoration.set_mode(mode_of(decorations));
		}
	}

	/// The compositor chose server-side (`true`) or client-side decorations.
	pub fn set_decorated(&self, mode: zxdg_toplevel_decoration_v1::Mode) {
		let server_side = mode == zxdg_toplevel_decoration_v1::Mode::ServerSide;
		if self.decorated.get() != server_side {
			tracing::debug!(id = self.id, server_side, "decoration mode changed");
		}
		self.decorated.set(server_side);
	}

	/// The compositor's fractional scale (`wp_fractional_scale_v1`).
	pub fn set_fraction(&self, scale: f64) {
		if self.fraction.replace(Some(scale)) != Some(scale) {
			tracing::debug!(id = self.id, scale, "scale changed");
			self.notify_resize();
		}
	}

	/// The compositor's preferred integer scale (`wl_surface` v6).
	pub fn set_preferred_scale(&self, scale: i32) {
		if self.preferred.replace(Some(scale)) != Some(scale) {
			tracing::debug!(id = self.id, scale, "scale changed");
			self.notify_resize();
		}
	}

	/// The surface entered (`true`) or left an output.
	pub fn output(&self, output: &WlOutput, entered: bool) {
		{
			let mut outputs = self.outputs.borrow_mut();
			outputs.retain(|o| o != output);
			if entered {
				outputs.push(output.clone());
			}
		}
		self.notify_resize();
	}

	/// An output changed its scale: re-evaluates the integer scale.
	pub fn outputs_changed(&self) {
		self.notify_resize();
	}

	/// The integer buffer scale: the compositor's preference, else the
	/// largest of the outputs the surface is on.
	fn integer_scale(&self) -> i32 {
		self.preferred.get().unwrap_or_else(|| {
			let outputs = self.outputs.borrow();
			self
				.shared
				.outputs
				.borrow()
				.iter()
				.filter(|o| outputs.contains(&o.proxy))
				.map(|o| o.scale)
				.max()
				.unwrap_or(1)
		})
	}

	/// Device pixels per point.
	pub fn scale(&self) -> f64 {
		match (self.fraction.get(), &self.viewport) {
			(Some(fraction), Some(_)) => fraction,
			_ => f64::from(self.integer_scale().max(1)),
		}
	}

	/// Tells the app the new size and scale (once configured, when they
	/// changed), then renders synchronously so the configure is answered
	/// with a matching buffer.
	fn notify_resize(&self) {
		if !self.configured.get() || !self.attached.get() {
			return;
		}
		self.sync_frame();
		let (size, scale) = (self.size.get(), self.scale());
		if self.delivered.get() == Some((size, scale)) {
			return;
		}
		match &self.viewport {
			Some(viewport) => {
				viewport.set_destination(size.width.round() as i32, size.height.round() as i32);
			},
			None => self.surface.set_buffer_scale(scale as i32),
		}
		if self
			.with_client(|app, host| app.resized(host, size, scale))
			.is_none()
		{
			self.queued.borrow_mut().push(Queued::Resize);
			return;
		}
		self.delivered.set(Some((size, scale)));
		self.webviews.rescale(self);
		self.run_frame();
	}

	// ------------------------------------------------------------ frames

	/// Requests a frame on the next frame callback.
	pub fn request_frame(&self) {
		self.frame_wanted.set(true);
	}

	/// Requests a frame after `seconds`; an earlier pending deadline wins.
	pub fn request_frame_after(&self, seconds: f64) {
		if seconds <= 0.0 {
			self.request_frame();
			return;
		}
		let due = now() + seconds;
		if self.deadline.get().is_none_or(|deadline| due < deadline) {
			self.deadline.set(Some(due));
		}
	}

	/// When the loop must run this window next (`None`: when an event
	/// arrives).
	pub fn due(&self) -> Option<f64> {
		let own = self.own_due();
		match (own, self.webviews.due()) {
			(Some(a), Some(b)) => Some(a.min(b)),
			(a, b) => a.or(b),
		}
	}

	/// When the window's own frames and timers must run next.
	fn own_due(&self) -> Option<f64> {
		if !self.configured.get() || self.states.get().suspended {
			return self.deadline.get();
		}
		let frame = self.frame_wanted.get().then(|| {
			if self.callbacks.get() == 0 {
				0.0
			} else {
				self.requested.get() + CALLBACK_TIMEOUT
			}
		});
		match (frame, self.deadline.get()) {
			(Some(a), Some(b)) => Some(a.min(b)),
			(a, b) => a.or(b),
		}
	}

	/// Starts a due frame: the deadline passed, or a frame is wanted and no
	/// frame callback is outstanding.
	pub fn service(&self, now: f64) {
		if self.deadline.get().is_some_and(|due| due <= now) {
			self.deadline.set(None);
			self.frame_wanted.set(true);
		}
		if self.callbacks.get() > 0 && now - self.requested.get() > CALLBACK_TIMEOUT {
			self.callbacks.set(0);
		}
		if self.frame_wanted.get() && self.callbacks.get() == 0 {
			self.run_frame();
		}
		self.webviews.service(self, now);
	}

	/// A frame callback arrived: the compositor is ready for the next frame.
	pub fn frame_done(&self) {
		self.callbacks.set(self.callbacks.get().saturating_sub(1));
	}

	/// Runs the app's frame under a new frame callback, then commits so the
	/// callback is armed even when the app presented nothing.
	fn run_frame(&self) {
		if !self.configured.get() || !self.attached.get() || self.states.get().suspended {
			return;
		}
		self.frame_wanted.set(false);
		let _ = self.surface.frame(&self.shared.qh, self.id);
		self.callbacks.set(self.callbacks.get() + 1);
		let start = now();
		self.requested.set(start);
		let period = self.shared.refresh_period(&self.outputs.borrow());
		let time = FrameTime { now: start, target: start + period };
		self.framing.set(true);
		if self
			.with_client(|app, host| app.frame(host, time))
			.is_none()
		{
			self.frame_wanted.set(true);
		}
		self.framing.set(false);
		self.surface.commit();
	}

	/// Changes that wait for the window's next commit (web view geometry)
	/// were made: outside the app's frame, which commits after it, one is
	/// asked for.
	pub fn commit_soon(&self) {
		if !self.framing.get() {
			self.request_frame();
		}
	}

	// ------------------------------------------------------------ window

	/// Asks for a content size (points); applied right away unless the
	/// compositor dictates the size (maximized, full screen, tiled).
	pub fn set_content_size(&self, size: Size) {
		let size = Size {
			width:  size.width.max(self.min_size.width),
			height: size.height.max(self.min_size.height),
		};
		self.wanted.set(size);
		if !self.states.get().constrained() {
			self.size.set(size);
			if self.client.borrow().is_none() {
				self.queued.borrow_mut().push(Queued::Resize);
			} else {
				self.notify_resize();
			}
		}
	}

	/// Enters or leaves full screen.
	pub fn toggle_fullscreen(&self) {
		if self.states.get().fullscreen {
			self.toplevel.unset_fullscreen();
		} else {
			self.toplevel.set_fullscreen(None);
		}
	}

	/// Maximizes or restores.
	pub fn toggle_maximized(&self) {
		let states = self.states.get();
		if states.fullscreen {
			return;
		}
		if states.maximized {
			self.toplevel.unset_maximized();
		} else {
			self.toplevel.set_maximized();
		}
	}

	/// Asks the compositor to raise and focus the window (`xdg_activation`,
	/// vouched for by the latest input in the focused window). Compositors
	/// that refuse to move focus mark the window as wanting attention.
	pub fn activate(&self) {
		let shared = &self.shared;
		let Some(activation) = &shared.globals.activation else {
			return;
		};
		let token = activation.get_activation_token(&shared.qh, self.id);
		if let (Some(seat), Some(focused)) = (&shared.globals.seat, shared.key_window()) {
			token.set_serial(shared.seat.serial.get(), seat);
			token.set_surface(&focused.surface);
		}
		token.set_app_id(app_identity().id.clone());
		token.commit();
	}

	/// The compositor draws the title bar and borders.
	pub fn decorated(&self) -> bool {
		self.decorated.get()
	}

	/// Opens the compositor's window menu at `at` for the press being
	/// handled (`xdg_toplevel.show_window_menu`).
	pub fn show_window_menu(&self, at: Point) {
		if !self.pressing.get() {
			return;
		}
		if let Some(wl_seat) = &self.shared.globals.seat {
			self.toplevel.show_window_menu(
				wl_seat,
				self.shared.seat.press_serial.get(),
				at.x.round() as i32,
				at.y.round() as i32,
			);
		}
	}

	/// Moves the window with the pointer from the press being handled.
	pub fn begin_move(&self) {
		let seat = &self.shared.seat;
		if !self.pressing.get() || self.states.get().fullscreen {
			return;
		}
		if let Some(wl_seat) = &self.shared.globals.seat {
			self.toplevel._move(wl_seat, seat.press_serial.get());
			seat.buttons.set(0);
		}
	}

	/// Keeps the screen awake while `keep` (Wayland inhibits idleness only
	/// while the surface is visible; both kinds do the same).
	pub fn prevent_sleep(&self, keep: Option<KeepAwake>) {
		let mut inhibitor = self.inhibitor.borrow_mut();
		match (keep, inhibitor.is_some()) {
			(Some(_), false) => {
				if let Some(manager) = &self.shared.globals.idle_inhibit {
					*inhibitor = Some(manager.create_inhibitor(&self.surface, &self.shared.qh, ()));
				}
			},
			(None, true) => {
				if let Some(inhibitor) = inhibitor.take() {
					inhibitor.destroy();
				}
			},
			_ => {},
		}
	}

	/// Installs `menu`'s accelerators (Wayland shows no menu bar).
	pub fn set_menu(&self, menu: Option<&Menu>) {
		*self.menu.borrow_mut() =
			menu.map_or_else(Vec::new, |menu| resolve(menu, Target::Linux, &self.app_name));
	}

	/// Ends a context menu the app drew in its document: runs `chosen` as
	/// [`run_command`](Self::run_command) does, then delivers
	/// [`Event::MenuClosed`]; after the current callback when one is running.
	pub fn end_menu(&self, chosen: Option<Command>) {
		if !self.attached.get() {
			return;
		}
		if self.client.borrow().is_none() {
			self.queued.borrow_mut().push(Queued::Menu(chosen));
			return;
		}
		if let Some(command) = chosen {
			self.run_command(command);
		}
		self.dispatch(Event::MenuClosed);
	}

	/// Runs a menu command: [`Event::Menu`] for app actions; roles are
	/// performed (Edit roles arrive as [`Event::Command`]).
	fn run_command(&self, command: Command) {
		let role = match command {
			Command::Id(id) => {
				self.dispatch(Event::Menu(id));
				return;
			},
			Command::Role(role) => role,
		};
		let edit = match role {
			Role::Undo => EditCommand::Undo,
			Role::Redo => EditCommand::Redo,
			Role::Cut => EditCommand::Cut,
			Role::Copy => EditCommand::Copy,
			Role::Paste => EditCommand::Paste,
			Role::SelectAll => EditCommand::SelectAll,
			Role::Minimize => {
				self.toplevel.set_minimized();
				return;
			},
			Role::Close => {
				self.request_close();
				return;
			},
			Role::Quit => {
				self.shared.quitting.set(true);
				return;
			},
			Role::ToggleFullScreen => {
				self.toggle_fullscreen();
				return;
			},
			_ => return,
		};
		self.dispatch(Event::Command(edit));
	}

	// ------------------------------------------------------------ keyboard

	/// The window gained or lost keyboard focus.
	pub fn keyboard_focus(&self, focused: bool) {
		let seat = &self.shared.seat;
		if !focused {
			if seat.repeat.get().is_some_and(|r| r.window == self.id) {
				seat.repeat.set(None);
			}
			if let Some(xkb) = seat.xkb.borrow_mut().as_mut() {
				xkb.reset_compose();
			}
			self.end_composition();
		}
		self.webviews.window_focus(focused);
		self.dispatch(Event::WindowFocus(focused));
	}

	/// A key transition of evdev key `code` (`repeat`: synthesized by the
	/// client-side repeat): [`Event::Key`] first, then (unconsumed key-downs)
	/// the menu's accelerators, the Edit-menu and clipboard equivalents, the
	/// text field's key bindings, F11 full screen, and typed text.
	pub fn key(&self, code: u32, down: bool, repeat: bool) {
		let seat = &self.shared.seat;
		let held = seat.held.get();
		let (key, unshifted, chars, repeats) = {
			let xkb = seat.xkb.borrow();
			let Some(xkb) = xkb.as_ref() else {
				return;
			};
			let key = xkb.key(code, held);
			(key, xkb.unshifted(code), xkb.characters(code, key), xkb.repeats(code))
		};
		if down && !repeat {
			let (rate, delay) = seat.repeat_info.get();
			seat
				.repeat
				.set((repeats && rate > 0).then(|| super::shared::Repeat {
					code,
					window: self.id,
					due: now() + f64::from(delay) / 1000.0,
					interval: 1.0 / f64::from(rate),
				}));
		} else if !down && seat.repeat.get().is_some_and(|r| r.code == code) {
			seat.repeat.set(None);
		}
		let mods = held.modifiers(Keymap::Pc);
		if self.webviews.focused().is_some() && self.key_to_page(code, down, key, held) {
			return;
		}
		let at = super::keyboard::virtual_key(code);
		let consumed =
			self.dispatch(Event::Key { key, code: at, unshifted, chars, mods, repeat, down });
		if !down {
			return;
		}
		if consumed {
			if let Some(xkb) = seat.xkb.borrow_mut().as_mut() {
				xkb.reset_compose();
			}
			return;
		}
		// Chords by their US keys on non-Latin layouts (Ctrl+С copies).
		let chord = vk::latin_key(key, at);
		let accelerated = find_accelerator(&self.menu.borrow(), chord, mods, Keymap::Pc).cloned();
		let page = self.webviews.focused().is_some();
		// A focused page edits its own text: the Edit menu's roles reach it
		// as their keys, like the first responder on macOS.
		let edits_page = page
			&& matches!(
				accelerated,
				Some(Command::Role(
					Role::Undo | Role::Redo | Role::Cut | Role::Copy | Role::Paste | Role::SelectAll
				))
			);
		if let Some(command) = accelerated
			&& !edits_page
		{
			self.run_command(command);
			return;
		}
		if page {
			if key == Key::Other(vk::F11) && held == Held::default() {
				self.toggle_fullscreen();
			} else {
				self.chord_to_page(code, held);
			}
			return;
		}
		let text_input = if self.caret.get().is_some() {
			TextInput::On
		} else {
			TextInput::Off
		};
		match conventions::binding(chord, held, Keymap::Pc, text_input) {
			Some(Binding::Menu(command)) => {
				self.dispatch(Event::Command(command));
				return;
			},
			Some(Binding::Text(command)) => {
				if let Some(command) = command {
					self.dispatch(Event::Command(command));
				}
				return;
			},
			None => {},
		}
		if let Some(command) = clipboard_command(chord, held) {
			self.dispatch(Event::Command(command));
			return;
		}
		if key == Key::Other(vk::F11) && held == Held::default() {
			self.toggle_fullscreen();
			return;
		}
		if text_input == TextInput::On && !held.ctrl && !held.alt && !held.meta {
			self.type_key(code);
		}
	}

	/// Hands a key to the focused page; `false` when the app takes it
	/// first: chords with Ctrl, Alt or Super and function keys go through
	/// the app's key handling and menu accelerators, reaching the page only
	/// when neither uses them.
	fn key_to_page(&self, code: u32, down: bool, key: Key, held: Held) -> bool {
		let seat = &self.shared.seat;
		let (sym, text) = {
			let xkb = seat.xkb.borrow();
			let Some(xkb) = xkb.as_ref() else {
				return false;
			};
			let text = xkb.characters(code, key);
			(xkb.sym(code), (!text.is_empty() && !text.chars().any(char::is_control)).then_some(text))
		};
		let function = (xkbcommon_dl::keysyms::F1..=xkbcommon_dl::keysyms::F35).contains(&sym);
		if down && (held.ctrl || held.alt || held.meta || function) {
			return false;
		}
		self.webviews.key(code, sym, down, text, held)
	}

	/// A chord the app left unused reaches the focused page.
	fn chord_to_page(&self, code: u32, held: Held) {
		let sym = match self.shared.seat.xkb.borrow().as_ref() {
			Some(xkb) => xkb.sym(code),
			None => return,
		};
		self.webviews.key(code, sym, true, None, held);
	}

	/// Types evdev key `code` into the focused field through compose
	/// sequences: a sequence in progress shows as preedit.
	fn type_key(&self, code: u32) {
		let typed = self
			.shared
			.seat
			.xkb
			.borrow_mut()
			.as_mut()
			.map(|xkb| xkb.typed(code));
		match typed {
			Some(super::keyboard::Typed::Text(text)) => {
				self.end_composition();
				self.dispatch(Event::Text(text));
			},
			Some(super::keyboard::Typed::Composing(keys)) => {
				self.composing.set(true);
				let end = keys.len();
				self.dispatch(Event::Preedit { text: keys, cursor: Some((end, end)) });
			},
			Some(super::keyboard::Typed::Nothing) | None => self.end_composition(),
		}
	}

	/// Clears a shown preedit.
	fn end_composition(&self) {
		if self.composing.replace(false) {
			self.dispatch(Event::Preedit { text: String::new(), cursor: None });
		}
	}

	// ------------------------------------------------------------ text input

	/// Focuses (`Some`) or blurs text input: enables the input method on
	/// this surface with the caret rect, or disables it.
	pub fn set_text_input(&self, caret: Option<Rect>) {
		self.caret.set(caret);
		if caret.is_none() {
			self.end_composition();
		}
		self.sync_text_input();
	}

	/// Tells the input method whether a field is focused here, and where.
	pub fn sync_text_input(&self) {
		let seat = &self.shared.seat;
		let text = seat.text.borrow();
		let Some(text) = text.as_ref() else {
			return;
		};
		if seat.text_focus.get() != Some(self.id) {
			return;
		}
		match self.caret.get() {
			Some(caret) => {
				text.enable();
				text.set_cursor_rectangle(
					caret.x.round() as i32,
					caret.y.round() as i32,
					caret.width.round().max(1.0) as i32,
					caret.height.round().max(1.0) as i32,
				);
			},
			None => text.disable(),
		}
		text.commit();
	}

	/// The input method's `done`: its commit, then its new preedit.
	pub fn ime_done(&self, preedit: Option<(String, i32, i32)>, commit: Option<String>) {
		if let Some(text) = commit.filter(|t| !t.is_empty()) {
			self.end_composition();
			self.dispatch(Event::Text(text));
		}
		match preedit.filter(|(text, ..)| !text.is_empty()) {
			Some((text, begin, end)) => {
				self.composing.set(true);
				let clamp = |v: i32| usize::try_from(v).ok().map(|v| v.min(text.len()));
				let cursor = clamp(begin).zip(clamp(end));
				self.dispatch(Event::Preedit { text, cursor });
			},
			None => self.end_composition(),
		}
	}

	// ------------------------------------------------------------ pointer

	/// The pointer entered the content, or frame strip `strip`, at `pos`
	/// (surface-local).
	pub fn pointer_enter(&self, pos: Point, strip: Option<usize>) {
		self.on_frame.set(strip);
		self.shared.cursors.apply(&self.shared, self.shown_cursor());
		self.pointer_motion(pos);
	}

	/// The pointer left the content or a frame strip (the app hears only
	/// the former).
	pub fn pointer_leave(&self) {
		self.edge.set(None);
		if self.on_frame.take().is_none() {
			self.dispatch(Event::PointerLeave);
		}
	}

	/// The cursor to show: a resize arrow over a resize handle, else the
	/// app's.
	fn shown_cursor(&self) -> Cursor {
		match self.edge.get() {
			Some(ResizeEdge::Top | ResizeEdge::Bottom) => Cursor::NsResize,
			Some(ResizeEdge::Left | ResizeEdge::Right) => Cursor::EwResize,
			Some(ResizeEdge::TopLeft | ResizeEdge::BottomRight) => Cursor::NwseResize,
			Some(ResizeEdge::TopRight | ResizeEdge::BottomLeft) => Cursor::NeswResize,
			_ => self.cursor.get(),
		}
	}

	/// Shows `cursor` over the window.
	pub fn set_cursor(&self, cursor: Cursor) {
		self.cursor.set(cursor);
		if self.shared.seat.pointer_focus.get() == Some(self.id) {
			self.shared.cursors.apply(&self.shared, self.shown_cursor());
		}
	}

	/// The resize edge at `pos` (relative to the content) when the window
	/// resizes from its own edges (client-side decorations, resizable,
	/// neither maximized nor full screen, no button held): the handles
	/// outside a framed window's edges and in its cut-off corners, else a
	/// band inside the edges.
	fn edge_at(&self, pos: Point) -> Option<ResizeEdge> {
		let states = self.states.get();
		if self.decorated.get()
			|| !self.resizable
			|| states.maximized
			|| states.fullscreen
			|| self.shared.seat.buttons.get() != 0
		{
			return None;
		}
		let size = self.size.get();
		if self.framed() {
			return frame::edge(pos, size);
		}
		if self.on_frame.get().is_some() {
			return None;
		}
		let (left, right) = (pos.x < RESIZE_BAND, pos.x > size.width - RESIZE_BAND);
		let (top, bottom) = (pos.y < RESIZE_BAND, pos.y > size.height - RESIZE_BAND);
		Some(match (left, right, top, bottom) {
			(true, _, true, _) => ResizeEdge::TopLeft,
			(_, true, true, _) => ResizeEdge::TopRight,
			(true, _, _, true) => ResizeEdge::BottomLeft,
			(_, true, _, true) => ResizeEdge::BottomRight,
			(true, ..) => ResizeEdge::Left,
			(_, true, ..) => ResizeEdge::Right,
			(_, _, true, _) => ResizeEdge::Top,
			(_, _, _, true) => ResizeEdge::Bottom,
			_ => return None,
		})
	}

	/// Pointer motion to `pos` on the surface it entered (the content, or a
	/// frame strip, which the app does not hear about).
	pub fn pointer_motion(&self, pos: Point) {
		let seat = &self.shared.seat;
		let strip = self.on_frame.get();
		let pos = match strip.and_then(|strip| self.frame.as_ref()?.origin(strip)) {
			Some(origin) => Point { x: pos.x + origin.x, y: pos.y + origin.y },
			None => pos,
		};
		seat.pointer_pos.set(pos);
		let edge = self.edge_at(pos);
		if self.edge.replace(edge) != edge {
			self.shared.cursors.apply(&self.shared, self.shown_cursor());
		}
		if edge.is_some() || strip.is_some() {
			return;
		}
		let mods = seat.held.get().modifiers(Keymap::Pc);
		self.dispatch(Event::PointerMove {
			pos,
			pressed: seat.buttons.get() != 0,
			pointer: Pointer::MOUSE,
			mods,
		});
	}

	/// A mouse button (evdev `code`) was pressed or released.
	pub fn pointer_button(&self, serial: u32, code: u32, pressed: bool) {
		let seat = &self.shared.seat;
		let Some(&(_, button, bit)) = BUTTONS.iter().find(|(c, ..)| *c == code) else {
			return;
		};
		let pos = seat.pointer_pos.get();
		let mods = seat.held.get().modifiers(Keymap::Pc);
		if pressed {
			seat.serial.set(serial);
			seat.press_serial.set(serial);
			if let (Some(edge), Some(wl_seat)) = (self.edge.get(), &self.shared.globals.seat)
				&& button == MouseButton::Left
			{
				self.toplevel.resize(wl_seat, serial, edge);
				return;
			}
			if self.on_frame.get().is_some() {
				return;
			}
			self.webviews.blur();
			seat.buttons.set(seat.buttons.get() | bit);
			let press = Press::next(self.last_press.get(), now(), pos, button, MULTI_CLICK);
			self.last_press.set(Some(press));
			self.pressing.set(true);
			self.dispatch(Event::PointerDown {
				pos,
				button,
				clicks: press.clicks,
				pointer: Pointer::MOUSE,
				mods,
			});
			self.pressing.set(false);
		} else {
			if seat.buttons.get() & bit == 0 {
				return;
			}
			seat.buttons.set(seat.buttons.get() & !bit);
			self.dispatch(Event::PointerUp { pos, button, pointer: Pointer::MOUSE, mods });
		}
	}

	/// The end of a pointer frame over a page: the page takes the scroll it
	/// carried (wheel notches as the app would scroll them) when it takes
	/// the wheel, else the app.
	pub fn web_pointer_frame(&self, axes: Axes) {
		let (dx, dy) = if axes.wheel {
			let notches = |steps: i32, value: f64| {
				if steps == 0 {
					value / 10.0
				} else {
					f64::from(steps) / 120.0
				}
			};
			(notches(axes.steps.0, axes.dx) * NOTCH, notches(axes.steps.1, axes.dy) * NOTCH)
		} else {
			(axes.dx, axes.dy)
		};
		if !self.webviews.scroll(self, dx, dy) {
			self.pointer_frame(axes);
		}
	}

	/// The end of a pointer frame: the scroll it carried, stamped with the
	/// compositor's time of its axis events ([`Host::event_time`]), which a
	/// client's kinetic scrolling measures the fingers' velocity by.
	pub fn pointer_frame(&self, axes: Axes) {
		let seat = &self.shared.seat;
		seat.event_time.set(axes.time.and_then(event_time));
		self.scroll_frame(axes);
		seat.event_time.set(None);
	}

	/// Dispatches the scroll of a pointer frame (none over the frame); Shift
	/// turns a vertical wheel horizontal, as on Windows.
	fn scroll_frame(&self, axes: Axes) {
		if self.on_frame.get().is_some() {
			return;
		}
		let seat = &self.shared.seat;
		let pos = seat.pointer_pos.get();
		let held = seat.held.get();
		let mods = held.modifiers(Keymap::Pc);
		if axes.wheel {
			let notches = |steps: i32, value: f64| {
				if steps == 0 {
					value / 10.0
				} else {
					f64::from(steps) / 120.0
				}
			};
			let (mut dx, mut dy) =
				(notches(axes.steps.0, axes.dx) * NOTCH, notches(axes.steps.1, axes.dy) * NOTCH);
			if held.ctrl && !held.alt && dx == 0.0 && dy != 0.0 {
				self.dispatch(Event::Magnify {
					pos,
					delta: conventions::wheel_magnification(dy),
					phase: ScrollPhase::None,
				});
				return;
			}
			if held.shift && dx == 0.0 {
				(dx, dy) = (dy, 0.0);
			}
			self.dispatch(Event::Scroll {
				pos,
				dx,
				dy,
				precise: false,
				phase: ScrollPhase::None,
				momentum: ScrollPhase::None,
				mods,
			});
			return;
		}
		let phase = if !axes.finger {
			ScrollPhase::None
		} else if axes.stopped {
			seat.scrolling.set(false);
			ScrollPhase::Ended
		} else if seat.scrolling.replace(true) {
			ScrollPhase::Changed
		} else {
			ScrollPhase::Began
		};
		self.dispatch(Event::Scroll {
			pos,
			dx: axes.dx,
			dy: axes.dy,
			precise: true,
			phase,
			momentum: ScrollPhase::None,
			mods,
		});
	}

	/// A touchpad pinch began, moved or ended (`scale` and `rotation`
	/// cumulative since it began).
	pub fn pinch(&self, phase: ScrollPhase, scale: f64, rotation: f64) {
		let seat = &self.shared.seat;
		let pos = seat.pointer_pos.get();
		if phase == ScrollPhase::Began {
			seat.pinch_scale.set(1.0);
			seat.pinch_rotation.set(0.0);
		}
		let (last_scale, last_rotation) = (seat.pinch_scale.get(), seat.pinch_rotation.get());
		let (scale, rotation) = if phase == ScrollPhase::Changed {
			(scale, rotation)
		} else {
			(last_scale, last_rotation)
		};
		seat.pinch_scale.set(scale);
		seat.pinch_rotation.set(rotation);
		self.dispatch(Event::Magnify { pos, delta: scale / last_scale - 1.0, phase });
		self.dispatch(Event::Rotate { pos, degrees: rotation - last_rotation, phase });
	}

	/// A three-finger touchpad swipe began, moved by `(dx, dy)` or ended.
	pub fn swipe(&self, phase: ScrollPhase, dx: f64, dy: f64) {
		let pos = self.shared.seat.pointer_pos.get();
		self.dispatch(Event::FingerSwipe { pos, dx, dy, phase });
	}

	// ------------------------------------------------------------ touch

	/// A finger touched down.
	pub fn touch_down(&self, serial: u32, id: i32, pos: Point) {
		let seat = &self.shared.seat;
		seat.serial.set(serial);
		let primary = seat.touches.borrow().is_empty();
		seat
			.touches
			.borrow_mut()
			.push(Touch { id, window: self.id, pos, primary, web: None });
		let clicks = if primary {
			let tap =
				Press::next(self.last_tap.get(), now(), pos, MouseButton::Left, MULTI_CLICK.for_taps());
			self.last_tap.set(Some(tap));
			tap.clicks
		} else {
			1
		};
		let mods = seat.held.get().modifiers(Keymap::Pc);
		self.dispatch(Event::PointerDown {
			pos,
			button: MouseButton::Left,
			clicks,
			pointer: touch_pointer(id, primary, 0.5),
			mods,
		});
	}

	/// A finger moved.
	pub fn touch_motion(&self, touch: Touch) {
		let mods = self.shared.seat.held.get().modifiers(Keymap::Pc);
		self.dispatch(Event::PointerMove {
			pos: touch.pos,
			pressed: true,
			pointer: touch_pointer(touch.id, touch.primary, 0.5),
			mods,
		});
	}

	/// A finger lifted.
	pub fn touch_up(&self, touch: Touch) {
		let mods = self.shared.seat.held.get().modifiers(Keymap::Pc);
		self.dispatch(Event::PointerUp {
			pos: touch.pos,
			button: MouseButton::Left,
			pointer: touch_pointer(touch.id, touch.primary, 0.0),
			mods,
		});
	}

	/// The compositor took touch `id` away.
	pub fn touch_cancel(&self, id: i32) {
		self.dispatch(Event::PointerCancel { id: TOUCH_IDS + id.unsigned_abs() });
	}
}

/// The [`Pointer`] of touch point `id`.
const fn touch_pointer(id: i32, primary: bool, pressure: f32) -> Pointer {
	Pointer {
		kind: PointerKind::Touch,
		id: TOUCH_IDS + id.unsigned_abs(),
		pressure,
		tilt: [0.0, 0.0],
		primary,
	}
}

/// The clipboard key equivalents of X11 and GTK: Ctrl+C/X/V, Ctrl+Insert
/// (copy), Shift+Insert (paste) and Shift+Delete (cut).
const fn clipboard_command(key: Key, held: Held) -> Option<EditCommand> {
	if held.alt || held.meta {
		return None;
	}
	match (key, held.ctrl, held.shift) {
		(Key::Char('c' | 'C'), true, false) | (Key::Other(vk::HELP), true, false) => {
			Some(EditCommand::Copy)
		},
		(Key::Char('x' | 'X'), true, false) | (Key::Delete, false, true) => Some(EditCommand::Cut),
		(Key::Char('v' | 'V'), true, false) | (Key::Other(vk::HELP), false, true) => {
			Some(EditCommand::Paste)
		},
		_ => None,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn configure_states_decode_in_native_order() {
		let raw: Vec<u8> = [1u32, 4, 9].iter().flat_map(|s| s.to_ne_bytes()).collect();
		let states = States::parse(&raw);
		assert!(states.maximized && states.suspended);
		assert!(!states.fullscreen && !states.tiled);
		assert!(states.constrained(), "a maximized window takes the compositor's size");
	}

	#[test]
	fn insert_and_delete_keys_reach_the_clipboard() {
		let ctrl = Held { ctrl: true, ..Held::default() };
		let shift = Held { shift: true, ..Held::default() };
		assert_eq!(clipboard_command(Key::Other(vk::HELP), ctrl), Some(EditCommand::Copy));
		assert_eq!(clipboard_command(Key::Other(vk::HELP), shift), Some(EditCommand::Paste));
		assert_eq!(clipboard_command(Key::Delete, shift), Some(EditCommand::Cut));
		assert_eq!(clipboard_command(Key::Char('c'), shift), None, "Shift+C types a C");
		assert_eq!(clipboard_command(Key::Char('v'), Held { alt: true, ..ctrl }), None);
	}
}
