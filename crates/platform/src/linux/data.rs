//! The clipboard and drag and drop through the seat's data device.
//!
//! Selections and drags other clients offer are read through pipes on the
//! main thread (bounded by [`READ_TIMEOUT`]); what this process offers is
//! written from a short-lived thread per request, so a slow reader never
//! stalls the windows. Reading this process's own offer would wait on
//! itself, so its own selection and drag are answered from memory.

use std::{
	cell::{Cell, RefCell},
	fs::File,
	io::{Read, Write},
	os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
	path::PathBuf,
	sync::Arc,
	time::{Duration, Instant},
};

use parking_lot::Mutex;
use wayland_client::{
	Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
	protocol::{
		wl_buffer::WlBuffer,
		wl_data_device::{self, WlDataDevice},
		wl_data_device_manager::{DndAction, WlDataDeviceManager},
		wl_data_offer::{self, WlDataOffer},
		wl_data_source::{self, WlDataSource},
		wl_shm::Format,
		wl_shm_pool::WlShmPool,
		wl_surface::WlSurface,
	},
};

use super::{dispatch::State, shared::Shared, window::Win};
use crate::{
	ClipboardData, DragData, DragKinds, DragOps, DropOp, Event, Image, MouseButton, Point, Pointer,
	conventions::Keymap,
};

/// Longest wait for another client to hand over offered data.
const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// Media types of plain text, preferred first.
const TEXT: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];
/// HTML.
const HTML: &str = "text/html";
/// Bitmaps.
const PNG: &str = "image/png";
/// Files and links.
const URI_LIST: &str = "text/uri-list";
/// Copied files for GNOME's and KDE's file managers.
const GNOME_FILES: &str = "x-special/gnome-copied-files";

/// Data this process offers, by media type.
#[derive(Debug, Default)]
pub struct Payload {
	/// Media types and their bytes.
	flavors: Vec<(&'static str, Arc<[u8]>)>,
	/// The clipboard contents it was built from.
	clip:    ClipboardData,
	/// The drag contents it was built from.
	drag:    DragData,
}

impl Payload {
	/// Offers `text` as every text type.
	fn add_text(&mut self, text: &str) {
		let bytes: Arc<[u8]> = Arc::from(text.as_bytes());
		for mime in TEXT {
			self.flavors.push((mime, Arc::clone(&bytes)));
		}
	}

	/// The clipboard flavors of `data`.
	fn clipboard(data: &ClipboardData) -> Self {
		let mut payload = Self { clip: data.clone(), ..Self::default() };
		if let Some(text) = &data.text {
			payload.add_text(text);
		}
		if let Some(html) = &data.html {
			payload.flavors.push((HTML, Arc::from(html.as_bytes())));
		}
		if let Some(png) = data.image.as_ref().and_then(encode_png) {
			payload.flavors.push((PNG, Arc::from(png)));
		}
		if !data.files.is_empty() {
			let uris: Vec<String> = data.files.iter().map(|path| file_uri(path)).collect();
			payload
				.flavors
				.push((URI_LIST, Arc::from(format!("{}\r\n", uris.join("\r\n")).as_bytes())));
			payload
				.flavors
				.push((GNOME_FILES, Arc::from(format!("copy\n{}", uris.join("\n")).as_bytes())));
		}
		payload
	}

	/// The flavors of a drag of `data`: files and URLs as a URI list, the
	/// text (else the URLs) as text.
	fn drag(data: &DragData) -> Self {
		let mut payload = Self { drag: data.clone(), ..Self::default() };
		let uris: Vec<String> = data
			.files
			.iter()
			.map(|path| file_uri(path))
			.chain(data.urls.iter().cloned())
			.collect();
		if !uris.is_empty() {
			payload
				.flavors
				.push((URI_LIST, Arc::from(format!("{}\r\n", uris.join("\r\n")).as_bytes())));
		}
		match &data.text {
			Some(text) => payload.add_text(text),
			None if !data.urls.is_empty() => payload.add_text(&data.urls.join("\n")),
			None => {},
		}
		payload
	}

	/// The bytes offered as `mime`.
	fn bytes(&self, mime: &str) -> Option<Arc<[u8]>> {
		self
			.flavors
			.iter()
			.find(|(m, _)| *m == mime)
			.map(|(_, bytes)| Arc::clone(bytes))
	}
}

/// What an offer from another client carries (user data of its
/// `wl_data_offer`).
#[derive(Debug, Default)]
pub struct Offered {
	/// Media types, in announcement order.
	mimes:   Mutex<Vec<String>>,
	/// Drag actions the source allows (`None` before it says).
	actions: Mutex<Option<DndAction>>,
}

impl Offered {
	/// The offer's first media type among `wanted`.
	fn first(&self, wanted: &[&'static str]) -> Option<&'static str> {
		let mimes = self.mimes.lock();
		wanted
			.iter()
			.copied()
			.find(|want| mimes.iter().any(|m| m == want))
	}
}

/// A drag from any client over one of the windows.
struct Incoming {
	/// Its offer (`None`: a drag without data).
	offer:   Option<WlDataOffer>,
	/// Serial of its `enter`, for accepting.
	serial:  u32,
	/// The window it is over.
	window:  u64,
	/// Pointer position.
	pos:     Point,
	/// What it carries (read at `enter`).
	data:    DragData,
	/// The window's last answer.
	answer:  Option<DropOp>,
	/// Operations the source allows.
	allowed: DragOps,
}

/// A drag the app asked for, started after the event that asked.
struct Pending {
	/// The window it starts from.
	window:  u64,
	/// What it carries.
	payload: Payload,
	/// Its image and the point held.
	image:   Option<(Image, Point)>,
	/// What targets may do.
	allowed: DragOps,
}

/// A drag this process runs.
struct Flight {
	/// Its source.
	source:  WlDataSource,
	/// The window it started from.
	window:  u64,
	/// Buttons held when it started (their release goes to the drag).
	buttons: u8,
	/// The action the compositor chose.
	action:  Cell<Option<DropOp>>,
	/// The icon surface and its buffer.
	icon:    Option<(WlSurface, WlBuffer)>,
}

/// The data device's state.
#[derive(Default)]
pub struct Data {
	/// The selection another client (or this one) offers.
	selection: RefCell<Option<WlDataOffer>>,
	/// This process's selection source and what it serves.
	own:       RefCell<Option<(WlDataSource, Arc<Payload>)>>,
	/// The drag over a window.
	incoming:  RefCell<Option<Incoming>>,
	/// A drag event is being handled: its answer is being collected.
	answering: Cell<bool>,
	/// The answer given while handling it.
	answer:    Cell<Option<DropOp>>,
	/// The drag the app asked for.
	pending:   RefCell<Option<Pending>>,
	/// The drag in flight.
	flight:    RefCell<Option<Flight>>,
	/// The drag in flight's payload (answers our own offers).
	carried:   RefCell<Option<Arc<Payload>>>,
}

impl Data {
	// --------------------------------------------------------- clipboard

	/// Makes `data` the selection (empty data clears it).
	pub fn set_clipboard(&self, shared: &Shared, data: &ClipboardData) {
		let seat = &shared.seat;
		let device = seat.device.borrow();
		let (Some(device), Some(manager)) = (device.as_ref(), &shared.globals.data) else {
			return;
		};
		if let Some((old, _)) = self.own.borrow_mut().take() {
			old.destroy();
		}
		if data.is_empty() {
			device.set_selection(None, seat.serial.get());
			return;
		}
		let payload = Arc::new(Payload::clipboard(data));
		let source = offer_source(manager, &shared.qh, &payload);
		device.set_selection(Some(&source), seat.serial.get());
		*self.own.borrow_mut() = Some((source, payload));
	}

	/// The selection's plain text.
	pub fn clipboard_text(&self, shared: &Shared) -> Option<String> {
		if let Some((_, payload)) = self.own.borrow().as_ref() {
			return payload.clip.text.clone();
		}
		let selection = self.selection.borrow();
		let offer = selection.as_ref()?;
		let mime = offered(offer)?.first(&TEXT)?;
		let bytes = receive(&shared.conn, offer, mime)?;
		Some(text_of(&bytes))
	}

	/// Every flavor of the selection.
	pub fn clipboard(&self, shared: &Shared) -> ClipboardData {
		if let Some((_, payload)) = self.own.borrow().as_ref() {
			return payload.clip.clone();
		}
		let selection = self.selection.borrow();
		let Some((offer, offered)) = selection.as_ref().and_then(|o| Some((o, offered(o)?))) else {
			return ClipboardData::default();
		};
		let read = |mime: &'static str| receive(&shared.conn, offer, mime);
		let text = offered.first(&TEXT).and_then(read).map(|b| text_of(&b));
		let html = offered.first(&[HTML]).and_then(read).map(|b| text_of(&b));
		let image = offered
			.first(&[PNG])
			.and_then(read)
			.and_then(|png| decode_png(&png));
		let files = offered
			.first(&[URI_LIST])
			.and_then(read)
			.map(|list| parse_uris(&text_of(&list)).0)
			.unwrap_or_default();
		ClipboardData { text, html, image, files }
	}

	/// The compositor announced a new selection.
	fn set_selection(&self, offer: Option<WlDataOffer>) {
		if let Some(old) = self.selection.replace(offer) {
			old.destroy();
		}
	}

	// ------------------------------------------------------------ drops

	/// A drag event is about to be handled: its answer starts as a
	/// rejection.
	pub fn answering(&self, event: &Event) {
		if matches!(event, Event::DragEnter { .. } | Event::DragOver { .. }) {
			self.answering.set(true);
			self.answer.set(None);
		}
	}

	/// The app answered the drag event it handled (see
	/// [`Host::set_drop_operation`](crate::Host::set_drop_operation)).
	pub fn set_answer(&self, op: Option<DropOp>) {
		if self.answering.get() {
			self.answer.set(op);
		}
	}

	/// The event was handled: tells the compositor what a drop on `win`
	/// would do.
	pub fn answered(&self, win: &Win) {
		if !self.answering.replace(false) {
			return;
		}
		let mut incoming = self.incoming.borrow_mut();
		let Some(drag) = incoming.as_mut().filter(|d| d.window == win.id) else {
			return;
		};
		let op = self.answer.get().filter(|op| drag.allowed.contains(*op));
		drag.answer = op;
		let Some(offer) = &drag.offer else {
			return;
		};
		let mime = offered(offer).and_then(|o| o.first(&[URI_LIST, TEXT[0], TEXT[1], TEXT[2]]));
		match op {
			Some(op) => {
				offer.accept(drag.serial, mime.map(str::to_owned));
				if offer.version() >= 3 {
					offer.set_actions(dnd_action(op), dnd_action(op));
				}
			},
			None => {
				offer.accept(drag.serial, None);
				if offer.version() >= 3 {
					offer.set_actions(DndAction::empty(), DndAction::empty());
				}
			},
		}
	}

	/// A drag entered `win`.
	fn enter(
		&self,
		shared: &Shared,
		win: &Win,
		serial: u32,
		pos: Point,
		offer: Option<WlDataOffer>,
	) {
		self.leave(shared);
		let data = offer
			.as_ref()
			.map(|offer| self.read_drag(shared, offer))
			.unwrap_or_default();
		let allowed = match offer.as_ref().map(|o| (o.version(), offered(o))) {
			Some((3.., Some(offered))) => offered.actions.lock().map_or(DragOps::COPY, drag_ops),
			Some(_) => DragOps::COPY,
			None => DragOps::ALL,
		};
		let kinds = DragKinds {
			files: data.files.len(),
			text:  data.text.is_some(),
			urls:  !data.urls.is_empty(),
		};
		*self.incoming.borrow_mut() =
			Some(Incoming { offer, serial, window: win.id, pos, data, answer: None, allowed });
		let mods = shared.seat.held.get().modifiers(Keymap::Pc);
		win.dispatch(Event::DragEnter { pos, kinds, allowed, mods });
	}

	/// The drag moved over its window.
	fn motion(&self, shared: &Shared, pos: Point) {
		let (window, allowed) = {
			let mut incoming = self.incoming.borrow_mut();
			let Some(drag) = incoming.as_mut() else {
				return;
			};
			drag.pos = pos;
			(drag.window, drag.allowed)
		};
		if let Some(win) = shared.window(window) {
			let mods = shared.seat.held.get().modifiers(Keymap::Pc);
			win.dispatch(Event::DragOver { pos, allowed, mods });
		}
	}

	/// The drag left its window (or was cancelled over it).
	fn leave(&self, shared: &Shared) {
		let Some(drag) = self.incoming.borrow_mut().take() else {
			return;
		};
		if let Some(offer) = drag.offer {
			offer.destroy();
		}
		if let Some(win) = shared.window(drag.window) {
			win.dispatch(Event::DragLeave);
		}
	}

	/// The drag was dropped on its window.
	fn dropped(&self, shared: &Shared) {
		let Some(drag) = self.incoming.borrow_mut().take() else {
			return;
		};
		let win = shared.window(drag.window);
		if let (Some(win), Some(op)) = (&win, drag.answer) {
			win.dispatch(Event::Drop { pos: drag.pos, data: drag.data, op });
		} else if let Some(win) = &win {
			win.dispatch(Event::DragLeave);
		}
		if let Some(offer) = drag.offer {
			if drag.answer.is_some() && offer.version() >= 3 {
				offer.finish();
			}
			offer.destroy();
		}
	}

	/// What a drag's offer carries: files and URLs from its URI list,
	/// text from its text (this process's own drag from memory).
	fn read_drag(&self, shared: &Shared, offer: &WlDataOffer) -> DragData {
		if let Some(payload) = self.carried.borrow().as_ref() {
			return payload.drag.clone();
		}
		let Some(offered) = offered(offer) else {
			return DragData::default();
		};
		let (files, urls) = offered
			.first(&[URI_LIST])
			.and_then(|mime| receive(&shared.conn, offer, mime))
			.map(|list| parse_uris(&text_of(&list)))
			.unwrap_or_default();
		let text = offered
			.first(&TEXT)
			.and_then(|mime| receive(&shared.conn, offer, mime))
			.map(|bytes| text_of(&bytes));
		DragData { files, blobs: Vec::new(), text, urls }
	}

	// ------------------------------------------------------------ drags

	/// Records a drag out of `win` to start once the press or pressed move
	/// being handled returns; ends it at once (as cancelled) when nothing
	/// is pressed, no operation is allowed or there is no data device.
	pub fn request_drag(
		&self,
		win: &Win,
		data: &DragData,
		image: Option<(&Image, Point)>,
		allowed: DragOps,
	) {
		let seat = &win.shared.seat;
		let pressed = win.pressing.get() || seat.buttons.get() != 0;
		if !pressed
			|| allowed.is_empty()
			|| seat.device.borrow().is_none()
			|| self.flight.borrow().is_some()
		{
			win.dispatch(Event::DragEnded(None));
			return;
		}
		*self.pending.borrow_mut() = Some(Pending {
			window: win.id,
			payload: Payload::drag(data),
			image: image.map(|(image, grab)| (image.clone(), grab)),
			allowed,
		});
	}

	/// Starts the drag `win` asked for during the event it just handled.
	pub fn start_pending_drag(&self, win: &Win) {
		let pending = {
			let mut pending = self.pending.borrow_mut();
			if pending.as_ref().is_none_or(|p| p.window != win.id) {
				return;
			}
			pending.take()
		};
		let Some(pending) = pending else {
			return;
		};
		let shared = &win.shared;
		let seat = &shared.seat;
		let device = seat.device.borrow();
		let (Some(device), Some(manager)) = (device.as_ref(), &shared.globals.data) else {
			return;
		};
		let payload = Arc::new(pending.payload);
		let source = offer_source(manager, &shared.qh, &payload);
		if source.version() >= 3 {
			source.set_actions(dnd_actions(pending.allowed));
		}
		let icon = pending
			.image
			.as_ref()
			.and_then(|(image, grab)| icon(shared, image, *grab));
		device.start_drag(
			Some(&source),
			&win.surface,
			icon.as_ref().map(|(surface, _)| surface),
			seat.press_serial.get(),
		);
		*self.carried.borrow_mut() = Some(payload);
		*self.flight.borrow_mut() = Some(Flight {
			source,
			window: win.id,
			buttons: seat.buttons.get(),
			action: Cell::new(None),
			icon,
		});
	}

	/// The drag in flight ended with `op`: its window gets the button
	/// release the drag took, then [`Event::DragEnded`].
	fn end_drag(&self, shared: &Shared, op: Option<DropOp>) {
		let Some(flight) = self.flight.borrow_mut().take() else {
			return;
		};
		self.carried.borrow_mut().take();
		flight.source.destroy();
		if let Some((surface, buffer)) = flight.icon {
			surface.destroy();
			buffer.destroy();
		}
		let seat = &shared.seat;
		seat.buttons.set(0);
		let Some(win) = shared.window(flight.window) else {
			return;
		};
		let pos = seat.pointer_pos.get();
		let mods = seat.held.get().modifiers(Keymap::Pc);
		for (bit, button) in
			[(1, MouseButton::Left), (2, MouseButton::Right), (4, MouseButton::Middle)]
		{
			if flight.buttons & bit != 0 {
				win.dispatch(Event::PointerUp { pos, button, pointer: Pointer::MOUSE, mods });
			}
		}
		win.dispatch(Event::DragEnded(op));
	}

	/// Serves `mime` of `payload` into `fd` from a thread.
	fn send(payload: &Payload, mime: &str, fd: OwnedFd) {
		let Some(bytes) = payload.bytes(mime) else {
			return;
		};
		let _ = std::thread::Builder::new()
			.name(String::from("stencil-clipboard"))
			.spawn(move || {
				let _ = File::from(fd).write_all(&bytes);
			});
	}
}

/// A data source offering every flavor of `payload`.
fn offer_source(
	manager: &WlDataDeviceManager,
	qh: &QueueHandle<State>,
	payload: &Arc<Payload>,
) -> WlDataSource {
	let source = manager.create_data_source(qh, Arc::clone(payload));
	for (mime, _) in &payload.flavors {
		source.offer((*mime).to_owned());
	}
	source
}

/// The offer's announced types and actions.
fn offered(offer: &WlDataOffer) -> Option<&Offered> {
	offer.data::<Offered>()
}

/// Reads `mime` of `offer` from its owner through a pipe, for at most
/// [`READ_TIMEOUT`].
fn receive(conn: &Connection, offer: &WlDataOffer, mime: &str) -> Option<Vec<u8>> {
	let mut fds = [0; 2];
	// SAFETY: `fds` has room for the two descriptors.
	if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
		return None;
	}
	// SAFETY: both descriptors were just created and are owned here.
	let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
	offer.receive(mime.to_owned(), write.as_fd());
	drop(write);
	conn.flush().ok()?;
	let deadline = Instant::now() + READ_TIMEOUT;
	let mut file = File::from(read);
	let mut bytes = Vec::new();
	let mut chunk = [0u8; 8192];
	loop {
		match file.read(&mut chunk) {
			Ok(0) => return Some(bytes),
			Ok(n) => bytes.extend_from_slice(&chunk[..n]),
			Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
				let left = deadline.saturating_duration_since(Instant::now());
				if left.is_zero() {
					return None;
				}
				let mut pollfd =
					libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
				// SAFETY: one initialized entry.
				unsafe { libc::poll(&mut pollfd, 1, left.as_millis().min(i32::MAX as u128) as i32) };
			},
			Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {},
			Err(_) => return None,
		}
	}
}

/// Text from offered bytes (lossy UTF-8, NUL-trimmed).
fn text_of(bytes: &[u8]) -> String {
	String::from_utf8_lossy(bytes)
		.trim_end_matches('\0')
		.to_owned()
}

/// The `file://` URI of `path`, percent-encoded.
fn file_uri(path: &std::path::Path) -> String {
	use std::os::unix::ffi::OsStrExt;
	let mut uri = String::from("file://");
	for &byte in path.as_os_str().as_bytes() {
		if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
			uri.push(char::from(byte));
		} else {
			uri.push_str(&format!("%{byte:02X}"));
		}
	}
	uri
}

/// Files (local `file://` URIs, decoded) and other URLs of a
/// `text/uri-list`.
fn parse_uris(list: &str) -> (Vec<PathBuf>, Vec<String>) {
	use std::os::unix::ffi::OsStringExt;
	let (mut files, mut urls) = (Vec::new(), Vec::new());
	for line in list
		.lines()
		.map(str::trim)
		.filter(|l| !l.is_empty() && !l.starts_with('#'))
	{
		let local = line
			.strip_prefix("file://localhost")
			.or_else(|| line.strip_prefix("file://"))
			.filter(|path| path.starts_with('/'));
		match local {
			Some(path) => {
				files.push(PathBuf::from(std::ffi::OsString::from_vec(percent_decode(path))))
			},
			None => urls.push(line.to_owned()),
		}
	}
	(files, urls)
}

/// Decodes `%XX` escapes.
fn percent_decode(text: &str) -> Vec<u8> {
	let bytes = text.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		let hex = |at: usize| bytes.get(at).and_then(|&b| char::from(b).to_digit(16));
		match (bytes[i], hex(i + 1), hex(i + 2)) {
			(b'%', Some(high), Some(low)) => {
				out.push((high * 16 + low) as u8);
				i += 3;
			},
			(byte, ..) => {
				out.push(byte);
				i += 1;
			},
		}
	}
	out
}

/// `image` as an RGBA PNG.
fn encode_png(image: &Image) -> Option<Vec<u8>> {
	let len = image.width as usize * image.height as usize;
	let mut png = Vec::new();
	stencil_image::encode_png(image.width, image.height, image.pixels.get(..len)?, &mut png).ok()?;
	Some(png)
}

/// A PNG as an image at scale 1.
fn decode_png(bytes: &[u8]) -> Option<Image> {
	let image =
		stencil_image::decode(stencil_image::Format::Png, bytes, stencil_image::Limits::NONE).ok()?;
	Some(Image {
		width:    image.width,
		height:   image.height,
		scale:    1.0,
		pixels:   Arc::from(image.pixels),
		template: false,
	})
}

/// The Wayland actions of `op`.
fn dnd_action(op: DropOp) -> DndAction {
	match op {
		DropOp::Copy | DropOp::Link => DndAction::Copy,
		DropOp::Move => DndAction::Move,
	}
}

/// The Wayland actions of `ops` (links travel as copies: Wayland has no
/// link action).
fn dnd_actions(ops: DragOps) -> DndAction {
	let mut actions = DndAction::empty();
	if ops.contains(DropOp::Copy) || ops.contains(DropOp::Link) {
		actions |= DndAction::Copy;
	}
	if ops.contains(DropOp::Move) {
		actions |= DndAction::Move;
	}
	actions
}

/// The operations of Wayland `actions` (ask lets the target choose).
fn drag_ops(actions: DndAction) -> DragOps {
	let mut ops = DragOps::NONE;
	if actions.intersects(DndAction::Copy | DndAction::Ask) {
		ops = ops.with(DropOp::Copy);
	}
	if actions.intersects(DndAction::Move | DndAction::Ask) {
		ops = ops.with(DropOp::Move);
	}
	ops
}

/// The operation of a Wayland action.
fn drop_op(action: DndAction) -> Option<DropOp> {
	if action.contains(DndAction::Move) {
		Some(DropOp::Move)
	} else if action.intersects(DndAction::Copy | DndAction::Ask) {
		Some(DropOp::Copy)
	} else {
		None
	}
}

/// A drag icon: `image` in a shared-memory buffer on its own surface,
/// offset so the pointer holds it at `grab`.
fn icon(shared: &Shared, image: &Image, grab: Point) -> Option<(WlSurface, WlBuffer)> {
	let shm = shared.globals.shm.as_ref()?;
	let (width, height) = (image.width as usize, image.height as usize);
	let stride = width * 4;
	let size = stride * height;
	if size == 0 || image.pixels.len() < width * height {
		return None;
	}
	// SAFETY: the name is NUL-terminated; the result is checked.
	let fd = unsafe { libc::memfd_create(c"stencil-drag-icon".as_ptr(), libc::MFD_CLOEXEC) };
	if fd < 0 {
		return None;
	}
	// SAFETY: a new descriptor owned by nobody else.
	let fd = unsafe { OwnedFd::from_raw_fd(fd) };
	let mut bytes = Vec::with_capacity(size);
	for pixel in image.pixels.iter().take(width * height) {
		let [r, g, b, a] = pixel.0;
		let premul = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
		bytes.extend_from_slice(&[premul(b), premul(g), premul(r), a]);
	}
	let mut file = File::from(fd);
	file.write_all(&bytes).ok()?;
	let pool = shm.create_pool(file.as_fd(), size as i32, &shared.qh, ());
	let buffer = pool.create_buffer(
		0,
		width as i32,
		height as i32,
		stride as i32,
		Format::Argb8888,
		&shared.qh,
		(),
	);
	pool.destroy();
	let surface = shared.globals.compositor.create_surface(&shared.qh, 0);
	let scale = image.scale.round().max(1.0) as i32;
	surface.set_buffer_scale(scale);
	let (x, y) = (-(grab.x.round() as i32), -(grab.y.round() as i32));
	if surface.version() >= 5 {
		surface.offset(x, y);
		surface.attach(Some(&buffer), 0, 0);
	} else {
		surface.attach(Some(&buffer), x, y);
	}
	surface.damage_buffer(0, 0, width as i32, height as i32);
	surface.commit();
	Some((surface, buffer))
}

delegate_noop!(State: WlDataDeviceManager);
delegate_noop!(State: WlShmPool);
delegate_noop!(State: ignore WlBuffer);

impl Dispatch<WlDataDevice, ()> for State {
	event_created_child!(State, WlDataDevice, [
		wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, Offered::default()),
	]);

	fn event(
		state: &mut Self,
		_: &WlDataDevice,
		event: wl_data_device::Event,
		_: &(),
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		let shared = &state.shared;
		let data = &shared.data;
		match event {
			wl_data_device::Event::Enter { serial, surface, x, y, id } => {
				let win = surface.data::<u64>().and_then(|&id| shared.window(id));
				match win {
					Some(win) => data.enter(shared, &win, serial, Point { x, y }, id),
					None => {
						if let Some(offer) = id {
							offer.destroy();
						}
					},
				}
			},
			wl_data_device::Event::Motion { x, y, .. } => data.motion(shared, Point { x, y }),
			wl_data_device::Event::Leave => data.leave(shared),
			wl_data_device::Event::Drop => data.dropped(shared),
			wl_data_device::Event::Selection { id } => data.set_selection(id),
			_ => {},
		}
	}
}

impl Dispatch<WlDataOffer, Offered> for State {
	fn event(
		_: &mut Self,
		_: &WlDataOffer,
		event: wl_data_offer::Event,
		offered: &Offered,
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		match event {
			wl_data_offer::Event::Offer { mime_type } => offered.mimes.lock().push(mime_type),
			wl_data_offer::Event::SourceActions { source_actions: WEnum::Value(actions) } => {
				*offered.actions.lock() = Some(actions);
			},
			_ => {},
		}
	}
}

impl Dispatch<WlDataSource, Arc<Payload>> for State {
	fn event(
		state: &mut Self,
		source: &WlDataSource,
		event: wl_data_source::Event,
		payload: &Arc<Payload>,
		_: &Connection,
		_: &QueueHandle<Self>,
	) {
		let shared = &state.shared;
		let data = &shared.data;
		let in_flight = data
			.flight
			.borrow()
			.as_ref()
			.is_some_and(|f| &f.source == source);
		match event {
			wl_data_source::Event::Send { mime_type, fd } => Data::send(payload, &mime_type, fd),
			wl_data_source::Event::Action { dnd_action: WEnum::Value(action) } if in_flight => {
				if let Some(flight) = data.flight.borrow().as_ref() {
					flight.action.set(drop_op(action));
				}
			},
			wl_data_source::Event::DndFinished if in_flight => {
				let op = data.flight.borrow().as_ref().and_then(|f| f.action.get());
				data.end_drag(shared, op);
			},
			wl_data_source::Event::Cancelled => {
				if in_flight {
					data.end_drag(shared, None);
					return;
				}
				let mut own = data.own.borrow_mut();
				if own.as_ref().is_some_and(|(s, _)| s == source) {
					own.take();
				}
				source.destroy();
			},
			_ => {},
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn uri_lists_split_local_files_from_links_and_decode_them() {
		let (files, urls) = parse_uris(
			"# comment\r\nfile:///tmp/a%20b.txt\r\nfile://localhost/etc/hosts\r\nhttps://x.dev/?q=1\r\n",
		);
		assert_eq!(files, [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/etc/hosts")]);
		assert_eq!(urls, ["https://x.dev/?q=1"]);
	}

	#[test]
	fn file_uris_round_trip_through_the_parser() {
		let path = PathBuf::from("/home/me/100% [draft].md");
		let (files, _) = parse_uris(&file_uri(&path));
		assert_eq!(files, [path]);
	}

	#[test]
	fn asking_sources_allow_both_copy_and_move() {
		let ops = drag_ops(DndAction::Ask);
		assert!(ops.contains(DropOp::Copy) && ops.contains(DropOp::Move));
		assert_eq!(drag_ops(DndAction::empty()), DragOps::NONE);
		assert_eq!(dnd_actions(DragOps::LINK), DndAction::Copy, "links travel as copies");
	}
}
