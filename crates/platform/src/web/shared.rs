//! State shared by the [`Host`], the DOM listeners and the
//! [`Mount`](super::Mount): the app, re-entrancy queue, frame clock, geometry
//! and text-input state.

use std::{
	cell::{Cell, RefCell},
	rc::Rc,
};

use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{
	AddEventListenerOptions, ClipboardEvent, Document, EventTarget, FocusOptions, HtmlCanvasElement,
	HtmlElement, HtmlTextAreaElement, MediaQueryList, Performance, ResizeObserver, Window,
};

use super::host::Host;
use crate::{
	App, Cursor, Event, FrameTime, Rect, Size,
	conventions::{Keymap, Press},
};

/// Media query for the dark color scheme.
pub const DARK_QUERY: &str = "(prefers-color-scheme: dark)";
/// Media query for the Reduce Motion setting.
pub const REDUCE_MOTION_QUERY: &str = "(prefers-reduced-motion: reduce)";

/// The app together with the host handle it is called with.
pub struct Client {
	/// The application.
	app:  Box<dyn App>,
	/// The handle passed to every callback.
	host: Host,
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

/// A DOM listener registered by the host, removed on unmount.
struct Listener {
	/// Where it listens.
	target:   EventTarget,
	/// Event type.
	kind:     &'static str,
	/// The JS function wrapping the handler.
	callback: Callback<web_sys::Event>,
}

/// A JS callback taking one argument.
type Callback<A> = Closure<dyn FnMut(A)>;

/// A DOM event handler of the host.
pub type Handler = fn(&Shared, &web_sys::Event);

/// Everything the host keeps per mounted canvas.
pub struct Shared {
	/// The browser window.
	pub window:          Window,
	/// The page.
	pub document:        Document,
	/// The clock behind [`Host::now`].
	performance:         Performance,
	/// The canvas the app renders into.
	pub canvas:          HtmlCanvasElement,
	/// Hidden element that receives typing and IME composition while text
	/// input is on.
	pub textarea:        HtmlTextAreaElement,
	/// Keyboard conventions of the platform.
	pub keymap:          Keymap,
	/// The app and host; `None` while a callback runs (and after unmount).
	client:              RefCell<Option<Client>>,
	/// Listeners, timers and the app are live.
	mounted:             Cell<bool>,
	/// [`Host::quit`] was called: unmount once the callback returns.
	quit:                Cell<bool>,
	/// Events, resizes and wakes that arrived re-entrantly.
	queued:              RefCell<Vec<Queued>>,
	/// The app asked for another frame.
	frame_requested:     Cell<bool>,
	/// Pending `requestAnimationFrame` handle.
	animation_frame:     Cell<Option<i32>>,
	/// Timestamp of the previous animation frame, in ms.
	last_frame:          Cell<f64>,
	/// Measured display refresh interval, in seconds.
	refresh_interval:    Cell<f64>,
	/// Pending `request_frame_after` timeout handle.
	timer:               Cell<Option<i32>>,
	/// [`Host::now`] at which `timer` fires.
	timer_deadline:      Cell<f64>,
	/// Animation-frame callback.
	on_animation_frame:  RefCell<Option<Callback<f64>>>,
	/// Timeout callback.
	on_timer:            RefCell<Option<Closure<dyn FnMut()>>>,
	/// Watches the canvas's CSS content box.
	resize_observer:     RefCell<Option<(ResizeObserver, Callback<js_sys::Array>)>>,
	/// Media query matching only the current `devicePixelRatio`, and its
	/// change callback.
	scale_query:         RefCell<Option<(MediaQueryList, Callback<web_sys::Event>)>>,
	/// DOM listeners.
	listeners:           RefCell<Vec<Listener>>,
	/// Canvas CSS size in points.
	size:                Cell<Size>,
	/// Device px per CSS px.
	scale:               Cell<f64>,
	/// Size and scale last delivered to [`App::resized`].
	delivered:           Cell<Option<(Size, f64)>>,
	/// Requested cursor.
	cursor:              Cell<Cursor>,
	/// Tooltip currently set on the canvas.
	tooltip:             RefCell<Option<String>>,
	/// Caret rect of the focused text field; `Some` enables text input.
	pub caret:           Cell<Option<Rect>>,
	/// A non-empty IME composition was reported.
	pub marked:          Cell<bool>,
	/// Clipboard text from the last paste or [`Host::set_clipboard_text`].
	pub clipboard:       RefCell<Option<String>>,
	/// The copy or cut event being dispatched, whose clipboard data
	/// [`Host::set_clipboard_text`] writes.
	pub clipboard_event: RefCell<Option<ClipboardEvent>>,
	/// Clipboard data was written into `clipboard_event`.
	pub clipboard_wrote: Cell<bool>,
	/// The canvas or its text-input element has keyboard focus.
	pub focused:         Cell<bool>,
	/// The canvas is the fullscreen element.
	pub fullscreen:      Cell<bool>,
	/// Last reported dark color scheme.
	pub dark:            Cell<bool>,
	/// Last reported Reduce Motion setting.
	pub reduce_motion:   Cell<bool>,
	/// Previous press, for click counting.
	pub last_press:      Cell<Option<Press>>,
}

impl Shared {
	/// Host state for `canvas`; nothing is registered yet.
	pub fn new(canvas: HtmlCanvasElement) -> Rc<Self> {
		let window = web_sys::window().expect("stencil_platform::run needs a browser window");
		let document = window.document().expect("the window has a document");
		let performance = window
			.performance()
			.expect("the window has performance timing");
		let textarea = document
			.create_element("textarea")
			.expect("textarea is a valid element name")
			.unchecked_into::<HtmlTextAreaElement>();
		let keymap = Keymap::detect(&window.navigator());
		let matches = |query: &str| {
			window
				.match_media(query)
				.ok()
				.flatten()
				.is_some_and(|list| list.matches())
		};
		let dark = matches(DARK_QUERY);
		let reduce_motion = matches(REDUCE_MOTION_QUERY);
		let fullscreen = document
			.fullscreen_element()
			.is_some_and(|element| canvas.is_same_node(Some(element.as_ref())));
		let focused = document
			.active_element()
			.is_some_and(|element| canvas.is_same_node(Some(element.as_ref())));
		Rc::new(Self {
			window,
			document,
			performance,
			canvas,
			textarea,
			keymap,
			client: RefCell::new(None),
			mounted: Cell::new(false),
			quit: Cell::new(false),
			queued: RefCell::new(Vec::new()),
			frame_requested: Cell::new(false),
			animation_frame: Cell::new(None),
			last_frame: Cell::new(0.0),
			refresh_interval: Cell::new(1.0 / 60.0),
			timer: Cell::new(None),
			timer_deadline: Cell::new(0.0),
			on_animation_frame: RefCell::new(None),
			on_timer: RefCell::new(None),
			resize_observer: RefCell::new(None),
			scale_query: RefCell::new(None),
			listeners: RefCell::new(Vec::new()),
			size: Cell::new(Size::default()),
			scale: Cell::new(1.0),
			delivered: Cell::new(None),
			cursor: Cell::new(Cursor::Arrow),
			tooltip: RefCell::new(None),
			caret: Cell::new(None),
			marked: Cell::new(false),
			clipboard: RefCell::new(None),
			clipboard_event: RefCell::new(None),
			clipboard_wrote: Cell::new(false),
			focused: Cell::new(focused),
			fullscreen: Cell::new(fullscreen),
			dark: Cell::new(dark),
			reduce_motion: Cell::new(reduce_motion),
			last_press: Cell::new(None),
		})
	}

	/// Installs the app and the frame and resize callbacks, runs `attached`,
	/// then the first resize + frame.
	pub fn attach(self: &Rc<Self>, app: Box<dyn App>) {
		let shared = Rc::clone(self);
		self
			.on_animation_frame
			.replace(Some(Closure::new(move |timestamp: f64| shared.animation_frame(timestamp))));
		let shared = Rc::clone(self);
		self
			.on_timer
			.replace(Some(Closure::new(move || shared.timer_fired())));
		let shared = Rc::clone(self);
		let on_resize = Closure::new(move |entries: js_sys::Array| {
			let content = entries.iter().last().map(|entry| {
				entry
					.unchecked_into::<web_sys::ResizeObserverEntry>()
					.content_rect()
			});
			if let Some(content) = content {
				shared.resize(Size { width: content.width(), height: content.height() });
			}
		});
		if let Ok(observer) = ResizeObserver::new(on_resize.as_ref().unchecked_ref()) {
			observer.observe(&self.canvas);
			self.resize_observer.replace(Some((observer, on_resize)));
		}
		self.watch_scale();
		let rect = self.canvas.get_bounding_client_rect();
		self
			.size
			.set(Size { width: rect.width(), height: rect.height() });
		self.scale.set(self.window.device_pixel_ratio());
		self.mounted.set(true);
		let host = Host::new(Rc::clone(self));
		self.client.replace(Some(Client { app, host }));
		self.with_client(|app, host| app.attached(host));
		self.resize(self.size.get());
	}

	/// Registers `handler` for `kind` events on `target` (non-passive, so
	/// handlers may cancel the default action).
	pub fn listen(self: &Rc<Self>, target: &EventTarget, kind: &'static str, handler: Handler) {
		let shared = Rc::clone(self);
		let callback = Callback::<web_sys::Event>::new(move |event: web_sys::Event| {
			handler(&shared, &event);
		});
		let options = AddEventListenerOptions::new();
		options.set_passive(false);
		let added = target.add_event_listener_with_callback_and_add_event_listener_options(
			kind,
			callback.as_ref().unchecked_ref(),
			&options,
		);
		if added.is_ok() {
			self
				.listeners
				.borrow_mut()
				.push(Listener { target: target.clone(), kind, callback });
		}
	}

	/// Tracks `devicePixelRatio` through a media query matching only its
	/// current value, re-armed after every change.
	fn watch_scale(self: &Rc<Self>) {
		let query = format!("(resolution: {}dppx)", self.window.device_pixel_ratio());
		let Some(list) = self.window.match_media(&query).ok().flatten() else {
			return;
		};
		let previous = self.scale_query.borrow_mut().take();
		let callback = if let Some((old, callback)) = previous {
			let _ =
				old.remove_event_listener_with_callback("change", callback.as_ref().unchecked_ref());
			callback
		} else {
			let shared = Rc::clone(self);
			Closure::new(move |_: web_sys::Event| {
				shared.watch_scale();
				shared.resize(shared.size.get());
			})
		};
		let _ = list.add_event_listener_with_callback("change", callback.as_ref().unchecked_ref());
		self.scale_query.replace(Some((list, callback)));
	}

	/// Current time in seconds on the `performance.now()` clock.
	pub fn now(&self) -> f64 {
		self.performance.now() / 1000.0
	}

	/// Canvas CSS size.
	pub const fn size(&self) -> Size {
		self.size.get()
	}

	/// Device px per CSS px.
	pub const fn scale(&self) -> f64 {
		self.scale.get()
	}

	/// Requests a frame on the next animation frame.
	pub fn request_frame(&self) {
		self.frame_requested.set(true);
		if self.animation_frame.get().is_some() || !self.mounted.get() {
			return;
		}
		let id = self
			.on_animation_frame
			.borrow()
			.as_ref()
			.and_then(|callback| {
				self
					.window
					.request_animation_frame(callback.as_ref().unchecked_ref())
					.ok()
			});
		self.animation_frame.set(id);
	}

	/// Requests a frame after `seconds`; an earlier pending deadline wins.
	pub fn request_frame_after(&self, seconds: f64) {
		if seconds <= 0.0 {
			self.request_frame();
			return;
		}
		let due = self.now() + seconds;
		if self.timer.get().is_some() && self.timer_deadline.get() <= due {
			return;
		}
		if let Some(old) = self.timer.take() {
			self.window.clear_timeout_with_handle(old);
		}
		if !self.mounted.get() {
			return;
		}
		let millis = (seconds * 1000.0).ceil().min(f64::from(i32::MAX)) as i32;
		let id = self.on_timer.borrow().as_ref().and_then(|callback| {
			self
				.window
				.set_timeout_with_callback_and_timeout_and_arguments_0(
					callback.as_ref().unchecked_ref(),
					millis,
				)
				.ok()
		});
		self.timer.set(id);
		self.timer_deadline.set(due);
	}

	/// The `request_frame_after` timeout fired.
	fn timer_fired(&self) {
		self.timer.set(None);
		self.timer_deadline.set(0.0);
		self.request_frame();
	}

	/// Animation-frame callback: one `frame` if requested, re-armed while
	/// frames keep being requested.
	fn animation_frame(&self, timestamp: f64) {
		self.animation_frame.set(None);
		let interval = (timestamp - self.last_frame.replace(timestamp)) / 1000.0;
		// Consecutive frames measure the display's refresh interval.
		if (1.0 / 250.0..=1.0 / 25.0).contains(&interval) {
			self.refresh_interval.set(interval);
		}
		if !self.frame_requested.get() || !self.mounted.get() {
			return;
		}
		self.frame_requested.set(false);
		let time =
			FrameTime { now: self.now(), target: timestamp / 1000.0 + self.refresh_interval.get() };
		if self
			.with_client(|app, host| app.frame(host, time))
			.is_none()
			|| self.frame_requested.get()
		{
			self.request_frame();
		}
	}

	/// The canvas's CSS size is `size`: sizes its backing store to device px
	/// and, when size or scale changed, runs `resized` then a synchronous
	/// `frame`.
	pub fn resize(&self, size: Size) {
		if !self.mounted.get() {
			return;
		}
		let scale = self.window.device_pixel_ratio();
		self.size.set(size);
		self.scale.set(scale);
		if self.delivered.get() == Some((size, scale)) {
			return;
		}
		self.canvas.set_width((size.width * scale).round() as u32);
		self.canvas.set_height((size.height * scale).round() as u32);
		self.place_text_input();
		let requested = self.frame_requested.replace(false);
		let now = self.now();
		let ran = self.with_client(|app, host| {
			app.resized(host, size, scale);
			app.frame(host, FrameTime { now, target: now });
		});
		if ran.is_none() {
			self.frame_requested.set(requested);
			self.queued.borrow_mut().push(Queued::Resize);
			return;
		}
		self.delivered.set(Some((size, scale)));
	}

	/// Runs `f` with the app and host, then performs queued work. Returns
	/// `None` when the app is already running a callback (re-entrancy).
	fn with_client<R>(&self, f: impl FnOnce(&mut dyn App, &mut Host) -> R) -> Option<R> {
		let mut client = self.client.borrow_mut().take()?;
		let result = f(client.app.as_mut(), &mut client.host);
		self.restore_client(client);
		Some(result)
	}

	/// Puts the client back and drains queued work; unmounts instead when
	/// the app quit.
	fn restore_client(&self, client: Client) {
		if !self.mounted.get() {
			return;
		}
		self.client.replace(Some(client));
		loop {
			if self.quit.take() {
				self.unmount();
				return;
			}
			let queued = std::mem::take(&mut *self.queued.borrow_mut());
			if queued.is_empty() {
				break;
			}
			for work in queued {
				match work {
					Queued::Event(event) => {
						self.dispatch(event);
					},
					Queued::Resize => self.resize(self.size.get()),
					Queued::Wake => self.wake(),
				}
			}
		}
	}

	/// Delivers an event to the app; returns whether it was consumed.
	pub fn dispatch(&self, event: Event) -> bool {
		if !self.mounted.get() {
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

	/// Delivers a [`Proxy::wake`](crate::Proxy::wake) (queued when a callback
	/// is running).
	pub fn wake(&self) {
		if !self.mounted.get() {
			return;
		}
		if self.with_client(|app, host| app.wake(host)).is_none() {
			self.queued.borrow_mut().push(Queued::Wake);
		}
	}

	/// [`Host::quit`]: unmount once the current callback returns.
	pub fn request_quit(&self) {
		self.quit.set(true);
	}

	/// Sets the canvas's CSS cursor.
	pub fn set_cursor(&self, cursor: Cursor) {
		if self.cursor.replace(cursor) == cursor {
			return;
		}
		let css = match cursor {
			Cursor::Arrow => "default",
			Cursor::Pointer => "pointer",
			Cursor::Text => "text",
			Cursor::Grab => "grab",
			Cursor::Grabbing => "grabbing",
			Cursor::Crosshair => "crosshair",
			Cursor::ZoomIn => "zoom-in",
			Cursor::NotAllowed => "not-allowed",
		};
		let _ = self.canvas.style().set_property("cursor", css);
	}

	/// Sets or clears the canvas's `title` tooltip (skipped when unchanged).
	pub fn set_tooltip(&self, text: Option<&str>) {
		if self.tooltip.borrow().as_deref() == text {
			return;
		}
		self.tooltip.replace(text.map(str::to_owned));
		match text {
			Some(text) => self.canvas.set_title(text),
			None => {
				let _ = self.canvas.remove_attribute("title");
			},
		}
	}

	/// Enables (`Some`, caret rect in view points) or disables text input.
	/// Enabling focuses the text-input element when the canvas has focus;
	/// disabling drops any composition and returns focus to the canvas.
	pub fn set_text_input(&self, caret: Option<Rect>) {
		let previous = self.caret.replace(caret);
		if caret.is_some() {
			self.place_text_input();
			if previous.is_none() && self.focused.get() {
				focus(&self.textarea);
			}
		} else if previous.is_some() {
			self.marked.set(false);
			self.textarea.set_value("");
			if self.is_active(&self.textarea) {
				focus(&self.canvas);
			}
		}
	}

	/// Focuses what keyboard input goes to: the text-input element while
	/// text input is on, else the canvas.
	pub fn focus_input(&self) {
		if self.caret.get().is_some() {
			focus(&self.textarea);
		} else {
			focus(&self.canvas);
		}
	}

	/// Whether `element` is the page's focused element.
	pub fn is_active(&self, element: &HtmlElement) -> bool {
		self
			.document
			.active_element()
			.is_some_and(|active| element.is_same_node(Some(active.as_ref())))
	}

	/// Whether keyboard focus is on the canvas or its text-input element.
	pub fn has_focus(&self) -> bool {
		self.is_active(&self.canvas) || self.is_active(&self.textarea)
	}

	/// Moves the text-input element over the caret so IME candidate windows
	/// open next to it.
	fn place_text_input(&self) {
		let Some(caret) = self.caret.get() else {
			return;
		};
		let left = f64::from(self.canvas.offset_left() + self.canvas.client_left()) + caret.x;
		let top = f64::from(self.canvas.offset_top() + self.canvas.client_top()) + caret.y;
		let height = caret.height.max(1.0);
		let style = self.textarea.style();
		let _ = style.set_property("left", &format!("{left}px"));
		let _ = style.set_property("top", &format!("{top}px"));
		let _ = style.set_property("height", &format!("{height}px"));
		let _ = style.set_property("font-size", &format!("{height}px"));
	}

	/// Detaches everything: listeners, observers, timers, the text-input
	/// element and the app. Idempotent; safe inside a callback (the app is
	/// dropped when it returns).
	pub fn unmount(&self) {
		if !self.mounted.replace(false) {
			return;
		}
		if let Some(id) = self.animation_frame.take() {
			let _ = self.window.cancel_animation_frame(id);
		}
		if let Some(id) = self.timer.take() {
			self.window.clear_timeout_with_handle(id);
		}
		for listener in self.listeners.take() {
			let _ = listener.target.remove_event_listener_with_callback(
				listener.kind,
				listener.callback.as_ref().unchecked_ref(),
			);
		}
		if let Some((observer, _)) = self.resize_observer.take() {
			observer.disconnect();
		}
		if let Some((list, callback)) = self.scale_query.take() {
			let _ =
				list.remove_event_listener_with_callback("change", callback.as_ref().unchecked_ref());
		}
		self.on_animation_frame.take();
		self.on_timer.take();
		self.textarea.remove();
		let _ = self.canvas.remove_attribute("title");
		let _ = self.canvas.style().remove_property("cursor");
		self.queued.take();
		drop(self.client.take());
	}
}

/// Focuses `element` without scrolling the page.
fn focus(element: &HtmlElement) {
	let options = FocusOptions::new();
	options.set_prevent_scroll(true);
	let _ = element.focus_with_options(&options);
}
