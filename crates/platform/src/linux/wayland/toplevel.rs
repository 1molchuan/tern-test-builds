//! A window's `xdg_toplevel` and what the compositor does for it:
//! configures, scales, frame pacing on frame callbacks, decorations, the
//! client-side frame, blur, moves and resizes, activation, idle inhibition
//! and the input method's cursor rectangle.

use std::{
	cell::{Cell, RefCell},
	ffi::c_void,
	ptr::NonNull,
	rc::Rc,
};

use wayland_client::{
	Proxy as _,
	protocol::{wl_output::WlOutput, wl_surface::WlSurface},
};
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
	Conn,
	frame::{self, Frame, Look},
};
use crate::{
	Backdrop, Chrome, Cursor, Decorations, KeepAwake, Point, Rect, Size, WindowOptions,
	app_identity,
	linux::{
		GpuSurface,
		window::{Edge, States, Win},
	},
};

/// How long a frame callback may stay outstanding before it counts as lost
/// (a frame that presented nothing on an unmapped surface): hidden windows
/// that want frames get one this often.
const CALLBACK_TIMEOUT: f64 = 1.0;

/// Decodes the `states` array of `xdg_toplevel.configure`.
fn parse_states(raw: &[u8]) -> States {
	let mut states = States::default();
	for chunk in raw.as_chunks::<4>().0 {
		match u32::from_ne_bytes(*chunk) {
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

/// The `xdg-decoration` mode that asks for `decorations`.
const fn mode_of(decorations: Decorations) -> zxdg_toplevel_decoration_v1::Mode {
	match decorations {
		Decorations::Server => zxdg_toplevel_decoration_v1::Mode::ServerSide,
		Decorations::Client => zxdg_toplevel_decoration_v1::Mode::ClientSide,
	}
}

/// The `xdg_toplevel` resize edge of `edge`.
const fn resize_edge(edge: Edge) -> ResizeEdge {
	match edge {
		Edge::Top => ResizeEdge::Top,
		Edge::Bottom => ResizeEdge::Bottom,
		Edge::Left => ResizeEdge::Left,
		Edge::Right => ResizeEdge::Right,
		Edge::TopLeft => ResizeEdge::TopLeft,
		Edge::TopRight => ResizeEdge::TopRight,
		Edge::BottomLeft => ResizeEdge::BottomLeft,
		Edge::BottomRight => ResizeEdge::BottomRight,
	}
}

/// A window's toplevel and the compositor's state for it.
pub struct Toplevel {
	/// The connection.
	pub wl:      Rc<Conn>,
	/// The surface the GPU presents to.
	pub surface: WlSurface,
	/// Its `xdg_surface` role.
	xdg:         XdgSurface,
	/// Its toplevel role.
	role:        XdgToplevel,
	/// Decoration negotiation (`None` for [`Chrome::None`] windows and
	/// compositors without `xdg-decoration`).
	decoration:  Option<ZxdgToplevelDecorationV1>,
	/// The decorations last asked of the compositor.
	asked:       Cell<Decorations>,
	/// The compositor draws the title bar and borders.
	decorated:   Cell<bool>,
	/// The shadow and outer resize handles while decorations are the
	/// client's (`None` for [`Chrome::None`] windows and without
	/// subsurfaces or shared memory).
	frame:       Option<Frame>,
	/// The frame strip the pointer is over (`None`: the content).
	strip:       Cell<Option<usize>>,
	/// Background blur behind a window with a material.
	effect:      Option<ExtBackgroundEffectSurfaceV1>,
	/// What the window shows behind its content.
	backdrop:    Cell<Backdrop>,
	/// The blur region last sent (`None`: none).
	blurred:     RefCell<Option<Vec<[i32; 4]>>>,
	/// The window geometry last set.
	geometry:    Cell<Option<(i32, i32)>>,
	/// Fractional scale notifications.
	fractional:  Option<WpFractionalScaleV1>,
	/// Buffer-to-surface scaling (with `fractional`).
	viewport:    Option<WpViewport>,
	/// The toplevel configure waiting for its `xdg_surface.configure`.
	pending:     Cell<(i32, i32, States)>,
	/// The serial of the latest `xdg_surface.configure`, acknowledged and
	/// applied once the events read with it are dispatched.
	unacked:     Cell<Option<u32>>,
	/// The compositor's fractional scale.
	fraction:    Cell<Option<f64>>,
	/// The compositor's preferred integer scale (`wl_surface` v6).
	preferred:   Cell<Option<i32>>,
	/// Outputs the surface is on.
	outputs:     RefCell<Vec<WlOutput>>,
	/// Frame callbacks in flight; no frame runs until they arrive.
	callbacks:   Cell<u32>,
	/// When the latest frame callback was requested.
	requested:   Cell<f64>,
	/// Keeps the screen awake.
	inhibitor:   RefCell<Option<ZwpIdleInhibitorV1>>,
}

#[expect(
	clippy::unused_self,
	reason = "the window core calls both servers' parts with the same signatures"
)]
impl Toplevel {
	/// The toplevel of window `id` with `options`; the compositor's first
	/// configure follows.
	pub fn new(wl: &Rc<Conn>, id: u64, options: &WindowOptions) -> Self {
		let qh = &wl.qh;
		let globals = &wl.globals;
		let surface = globals.compositor.create_surface(qh, id);
		let xdg = globals.wm_base.get_xdg_surface(&surface, qh, id);
		let toplevel = xdg.get_toplevel(qh, id);
		toplevel.set_title(options.title.clone());
		toplevel.set_app_id(app_identity().id.clone());
		if let (Some(manager), Some(icon)) = (&globals.icons, wl.toplevel_icon()) {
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
			.then(|| Frame::new(wl, &surface, id))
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
		Self {
			wl: Rc::clone(wl),
			surface,
			xdg,
			role: toplevel,
			decoration,
			asked: Cell::new(asked),
			decorated: Cell::new(false),
			frame,
			strip: Cell::new(None),
			effect,
			backdrop: Cell::new(Backdrop::Material),
			blurred: RefCell::new(None),
			geometry: Cell::new(None),
			fractional,
			viewport,
			pending: Cell::new((0, 0, States::default())),
			unacked: Cell::new(None),
			fraction: Cell::new(None),
			preferred: Cell::new(None),
			outputs: RefCell::new(Vec::new()),
			callbacks: Cell::new(0),
			requested: Cell::new(0.0),
			inhibitor: RefCell::new(None),
		}
	}

	/// The window's `wl_surface` on the connection, for the GPU.
	pub fn gpu_surface(&self) -> GpuSurface {
		GpuSurface::Wayland {
			display: NonNull::new(self.wl.connection.backend().display_ptr().cast::<c_void>())
				.expect("the host's connection has a display"),
			surface: NonNull::new(self.surface.id().as_ptr().cast::<c_void>())
				.expect("an open window's surface is alive"),
		}
	}

	/// Destroys the protocol objects (after the app dropped its GPU
	/// surface).
	pub fn destroy(&self) {
		self.unacked.set(None);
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
		self.role.destroy();
		self.xdg.destroy();
		self.surface.destroy();
	}

	// --------------------------------------------------------- configure

	/// `xdg_toplevel.configure`: remembered until the surface's configure.
	pub fn toplevel_configure(&self, width: i32, height: i32, states: &[u8]) {
		self.pending.set((width, height, parse_states(states)));
	}

	/// `xdg_surface.configure`: waits for [`Self::apply_configure`].
	pub fn surface_configure(&self, serial: u32) {
		self.unacked.set(Some(serial));
	}

	/// Acknowledges and applies `win`'s latest configure, if one arrived
	/// since the last call. The loop calls it once the events read together
	/// are dispatched: of the configures an interactive resize streams in
	/// meanwhile, only the latest is rendered (xdg-shell lets a client skip
	/// to it), so the window keeps up with the pointer instead of rendering
	/// each intermediate size in turn.
	pub fn apply_configure(&self, win: &Win) {
		if let Some(serial) = self.unacked.take() {
			self.xdg.ack_configure(serial);
			let (width, height, states) = self.pending.get();
			let size = (width > 0 && height > 0)
				.then(|| Size { width: f64::from(width), height: f64::from(height) });
			win.configure(size, states);
		}
	}

	/// Whether the window shows its client-side frame: decorations are the
	/// client's, the chrome is not [`Chrome::None`], and the window floats
	/// (not maximized, full screen or tiled).
	const fn framed(&self, win: &Win) -> bool {
		let states = win.states.get();
		self.frame.is_some()
			&& !self.decorated.get()
			&& !states.maximized
			&& !states.fullscreen
			&& !states.tiled
	}

	/// The corner radius of the window in points: [`frame::RADIUS`] while
	/// [`framed`](Self::framed), else 0 (square).
	pub const fn radius(&self, win: &Win) -> f64 {
		if self.framed(win) { frame::RADIUS } else { 0.0 }
	}

	/// Brings the window geometry (the content, without the shadow), the
	/// client-side frame and the blur region in line with the size, scale
	/// and states. Returns whether anything changed; the changes apply with
	/// the surface's next commit.
	pub fn sync(&self, win: &Win) -> bool {
		let size = win.size.get();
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
			let look = self.framed(win).then(|| Look {
				size:      (width, height),
				scale:     self.scale(win),
				active:    win.states.get().activated,
				resizable: win.resizable,
			});
			changed |= frame.sync(&self.wl, look);
		}
		self.sync_blur(win) || changed
	}

	/// Sends the blur region the backdrop asks for when it changed: the
	/// window (its rounded corners carved out) unless the backdrop is
	/// `Blur(0)`. Nothing without the background-effect object or the
	/// compositor's blur capability. Returns whether a request went out.
	fn sync_blur(&self, win: &Win) -> bool {
		let Some(effect) = &self.effect else {
			return false;
		};
		if !self.wl.blur.get() || !win.is_configured() {
			return false;
		}
		let size = win.size.get();
		let slices = (self.backdrop.get() != Backdrop::Blur(0)).then(|| {
			frame::rounded_slices(
				size.width.round() as i32,
				size.height.round() as i32,
				self.radius(win).round() as i32,
			)
		});
		let mut blurred = self.blurred.borrow_mut();
		if *blurred == slices {
			return false;
		}
		match &slices {
			Some(slices) => {
				let region = self.wl.globals.compositor.create_region(&self.wl.qh, ());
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
	/// Returns whether a frame must carry the change.
	pub fn set_backdrop(&self, win: &Win, backdrop: Backdrop) -> bool {
		self.backdrop.set(backdrop);
		self.sync_blur(win)
	}

	/// The compositor's blur capability came or went: the region is sent
	/// afresh (the compositor forgets it while it cannot blur). Returns
	/// whether a frame must carry it.
	pub fn blur_changed(&self, win: &Win) -> bool {
		self.blurred.replace(None);
		self.sync_blur(win)
	}

	/// Asks the compositor for `decorations` unless they were the last
	/// asked for; its choice arrives as a decoration configure
	/// ([`Self::set_decorated`]).
	pub fn request_decorations(&self, win: &Win, decorations: Decorations) {
		if let Some(decoration) = &self.decoration
			&& self.asked.replace(decorations) != decorations
		{
			tracing::debug!(id = win.id, ?decorations, "decorations requested");
			decoration.set_mode(mode_of(decorations));
		}
	}

	/// The compositor chose server-side (`true`) or client-side decorations.
	pub fn set_decorated(&self, win: &Win, mode: zxdg_toplevel_decoration_v1::Mode) {
		let server_side = mode == zxdg_toplevel_decoration_v1::Mode::ServerSide;
		if self.decorated.get() != server_side {
			tracing::debug!(id = win.id, server_side, "decoration mode changed");
		}
		self.decorated.set(server_side);
	}

	/// The compositor draws the title bar and borders.
	pub const fn decorated(&self) -> bool {
		self.decorated.get()
	}

	// ------------------------------------------------------------ scale

	/// The compositor's fractional scale (`wp_fractional_scale_v1`).
	pub fn set_fraction(&self, win: &Win, scale: f64) {
		if self.fraction.replace(Some(scale)) != Some(scale) {
			tracing::debug!(id = win.id, scale, "scale changed");
			win.notify_resize();
		}
	}

	/// The compositor's preferred integer scale (`wl_surface` v6).
	pub fn set_preferred_scale(&self, win: &Win, scale: i32) {
		if self.preferred.replace(Some(scale)) != Some(scale) {
			tracing::debug!(id = win.id, scale, "scale changed");
			win.notify_resize();
		}
	}

	/// The surface entered (`true`) or left an output.
	pub fn output(&self, win: &Win, output: &WlOutput, entered: bool) {
		{
			let mut outputs = self.outputs.borrow_mut();
			outputs.retain(|o| o != output);
			if entered {
				outputs.push(output.clone());
			}
		}
		win.notify_resize();
	}

	/// The integer buffer scale: the compositor's preference, else the
	/// largest of the outputs the surface is on.
	fn integer_scale(&self) -> i32 {
		self.preferred.get().unwrap_or_else(|| {
			let outputs = self.outputs.borrow();
			self
				.wl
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
	pub fn scale(&self, _win: &Win) -> f64 {
		match (self.fraction.get(), &self.viewport) {
			(Some(fraction), Some(_)) => fraction,
			_ => f64::from(self.integer_scale().max(1)),
		}
	}

	/// The app is told `size` at `scale`: the buffer it presents next maps
	/// onto the surface at that size.
	pub fn resized(&self, _win: &Win, size: Size, scale: f64) {
		match &self.viewport {
			Some(viewport) => {
				viewport.set_destination(size.width.round() as i32, size.height.round() as i32);
			},
			None => self.surface.set_buffer_scale(scale as i32),
		}
	}

	/// No-op: a floating Wayland window takes the size of the buffers it
	/// presents.
	pub const fn request_size(&self, _win: &Win, _size: Size) {}

	// ------------------------------------------------------------ frames

	/// When a wanted frame may run: now with no frame callback outstanding,
	/// else once the outstanding one counts as lost.
	pub fn frame_due(&self) -> f64 {
		if self.callbacks.get() == 0 {
			0.0
		} else {
			self.requested.get() + CALLBACK_TIMEOUT
		}
	}

	/// Whether a frame may run at `now`: no frame callback is outstanding
	/// (one outstanding longer than [`CALLBACK_TIMEOUT`] is forgotten).
	pub fn frame_ready(&self, now: f64) -> bool {
		if self.callbacks.get() > 0 && now - self.requested.get() > CALLBACK_TIMEOUT {
			self.callbacks.set(0);
		}
		self.callbacks.get() == 0
	}

	/// A frame starts at `start`: it is drawn under a new frame callback.
	/// Returns the display's refresh period.
	pub fn begin_frame(&self, win: &Win, start: f64) -> f64 {
		let _ = self.surface.frame(&self.wl.qh, win.id);
		self.callbacks.set(self.callbacks.get() + 1);
		self.requested.set(start);
		self.wl.refresh_period(&self.outputs.borrow())
	}

	/// The frame ran: commits, so the callback is armed even when the app
	/// presented nothing.
	pub fn end_frame(&self) {
		self.surface.commit();
	}

	/// A frame callback arrived: the compositor is ready for the next frame.
	pub fn frame_done(&self) {
		self.callbacks.set(self.callbacks.get().saturating_sub(1));
	}

	// ------------------------------------------------------------ window

	/// Sets the title.
	pub fn set_title(&self, title: &str) {
		self.role.set_title(title.to_owned());
	}

	/// Asks the compositor to minimize the window.
	pub fn minimize(&self) {
		self.role.set_minimized();
	}

	/// Enters (`true`) or leaves full screen.
	pub fn set_fullscreen(&self, on: bool) {
		if on {
			self.role.set_fullscreen(None);
		} else {
			self.role.unset_fullscreen();
		}
	}

	/// Maximizes (`true`) or restores the window.
	pub fn set_maximized(&self, on: bool) {
		if on {
			self.role.set_maximized();
		} else {
			self.role.unset_maximized();
		}
	}

	/// Mapped windows are always shown: `activate` asks to raise and focus
	/// it.
	pub fn show(&self, win: &Win, activate: bool) {
		if activate {
			self.activate(win);
		}
	}

	/// Minimizes: Wayland clients cannot hide their windows.
	pub fn hide(&self) {
		self.minimize();
	}

	/// The content area at the origin: Wayland hides where windows are.
	pub const fn frame(&self, win: &Win) -> Rect {
		let size = win.size.get();
		Rect { x: 0.0, y: 0.0, width: size.width, height: size.height }
	}

	/// Asks the compositor to raise and focus the window (`xdg_activation`,
	/// vouched for by the latest input in the focused window). Compositors
	/// that refuse to move focus mark the window as wanting attention.
	pub fn activate(&self, win: &Win) {
		let wl = &self.wl;
		let Some(activation) = &wl.globals.activation else {
			return;
		};
		let token = activation.get_activation_token(&wl.qh, win.id);
		if let (Some(seat), Some(focused)) = (&wl.globals.seat, win.shared.key_window())
			&& let Some(focused) = focused.wayland()
		{
			token.set_serial(wl.seat.serial.get(), seat);
			token.set_surface(&focused.surface);
		}
		token.set_app_id(app_identity().id.clone());
		token.commit();
	}

	/// Opens the compositor's window menu at `at` for the press being
	/// handled (`xdg_toplevel.show_window_menu`).
	pub fn show_window_menu(&self, _win: &Win, at: Point) {
		if let Some(wl_seat) = &self.wl.globals.seat {
			self.role.show_window_menu(
				wl_seat,
				self.wl.seat.press_serial.get(),
				at.x.round() as i32,
				at.y.round() as i32,
			);
		}
	}

	/// Moves the window with the pointer from the press being handled;
	/// whether the compositor took the pointer.
	pub fn begin_move(&self, _win: &Win) -> bool {
		let Some(wl_seat) = &self.wl.globals.seat else {
			return false;
		};
		self.role._move(wl_seat, self.wl.seat.press_serial.get());
		true
	}

	/// Resizes the window from `edge` with the pointer from the press being
	/// handled.
	pub fn begin_resize(&self, _win: &Win, edge: Edge) {
		if let Some(wl_seat) = &self.wl.globals.seat {
			self
				.role
				.resize(wl_seat, self.wl.seat.press_serial.get(), resize_edge(edge));
		}
	}

	/// The resize edge at `pos` (relative to the content; `on_frame`: over
	/// the frame's strips): the handles outside a framed window's edges and
	/// in its cut-off corners, else a band inside the edges.
	pub fn edge_at(&self, win: &Win, pos: Point, on_frame: bool) -> Option<Edge> {
		if self.framed(win) {
			return frame::edge(pos, win.size.get());
		}
		if on_frame {
			return None;
		}
		Edge::within(pos, win.size.get())
	}

	/// The pointer is over frame strip `strip` (`None`: the content).
	pub fn set_strip(&self, strip: Option<usize>) {
		self.strip.set(strip);
	}

	/// `pos` on the surface the pointer is over, relative to the content.
	pub fn content_pos(&self, pos: Point) -> Point {
		match self
			.strip
			.get()
			.and_then(|strip| self.frame.as_ref()?.origin(strip))
		{
			Some(origin) => Point { x: pos.x + origin.x, y: pos.y + origin.y },
			None => pos,
		}
	}

	/// Keeps the screen awake while `keep` (Wayland inhibits idleness only
	/// while the surface is visible; both kinds do the same).
	pub fn prevent_sleep(&self, keep: Option<KeepAwake>) {
		let mut inhibitor = self.inhibitor.borrow_mut();
		match (keep, inhibitor.is_some()) {
			(Some(_), false) => {
				if let Some(manager) = &self.wl.globals.idle_inhibit {
					*inhibitor = Some(manager.create_inhibitor(&self.surface, &self.wl.qh, ()));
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

	/// Rings the system bell (`xdg_system_bell_v1`); silent without it.
	pub fn beep(&self) {
		if let Some(bell) = &self.wl.globals.bell {
			bell.ring(Some(&self.surface));
		}
	}

	/// Shows `cursor` over the window under the pointer.
	pub fn apply_cursor(&self, win: &Win, cursor: Cursor) {
		self.wl.cursors.apply(&self.wl, win.scale(), cursor);
	}

	/// Tells the input method whether a field that takes it is focused
	/// here, and where.
	pub fn sync_text_input(&self, win: &Win) {
		let seat = &self.wl.seat;
		let text = seat.text.borrow();
		let Some(text) = text.as_ref() else {
			return;
		};
		if win.shared.seat.text_focus.get() != Some(win.id) {
			return;
		}
		match win.caret.get().filter(|_| win.ime.get()) {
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

	/// Web views move with the window's next commit.
	pub const fn webviews_in_step(&self) -> bool {
		true
	}

	/// Web views show translucent where the compositor has
	/// `wp_alpha_modifier_v1`.
	pub fn webview_alpha(&self) -> bool {
		self.wl.globals.alpha_modifier.is_some()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn configure_states_decode_in_native_order() {
		let raw: Vec<u8> = [1u32, 4, 9].iter().flat_map(|s| s.to_ne_bytes()).collect();
		let states = parse_states(&raw);
		assert!(states.maximized && states.suspended);
		assert!(!states.fullscreen && !states.tiled);
		assert!(states.constrained(), "a maximized window takes the compositor's size");
	}
}
