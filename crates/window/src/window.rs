//! [`DocWindow`]: a [`Doc`] in a platform window (the macOS window's
//! `CAMetalLayer`, the Windows window, or a web page's `<canvas>`), rendered
//! on the host's frame clock.

use std::rc::Rc;

use stencil_kit::TooltipLayer;
#[cfg(any(target_os = "linux", target_os = "android"))]
use stencil_platform::menu::{self, Target};
use stencil_platform::{
	App as PlatformApp, EditCommand, Event, FrameTime, Host, MouseButton, Size, WebViewEvent,
	WebViewId, WindowOptions,
};
use stencil_thread::Wake;
use stencil_ui::{
	InputEvent, PointerButton, PointerSample, Ui, a11y,
	css::Length,
	gfx::{ErrorScope, Gpu, Presented, Renderer, Surface},
};
#[cfg(target_os = "linux")]
use stencil_ui::{WindowCorners, color::Rgba};
use web_time::Instant;

#[cfg(any(target_os = "linux", target_os = "android"))]
use crate::drawn_menu::{DrawnMenu, Route};
#[cfg(not(target_arch = "wasm32"))]
use crate::live::Live;
#[cfg(any(target_os = "linux", target_os = "android"))]
use crate::menus::Request;
#[cfg(target_os = "linux")]
use crate::page_menu::{PageAction, PageMenu};
use crate::{
	Doc, HostSync, SystemEvent, WebReport, clear_color,
	convert::{self, host_drop_op},
	menus::swallowed_release,
	modifiers, perf,
	resample::{Report, Resampler},
	translate,
	webviews::{self, WebViews},
};

/// A platform window showing a [`Doc`].
///
/// It owns the GPU surface, input, host sync, `-webkit-app-region` dragging,
/// the document's tooltip overlay ([`TooltipLayer`]), frame timing
/// (`STENCIL_PERF`), the `freeze-anims` timeline and, with a control
/// endpoint, the live control channel ([`crate::control`]).
///
/// Host hover moves wait for the next frame, and host precise scrolls
/// (trackpads) go out with the frames that show them, resampled to each
/// frame's presentation time ([`crate::resample`]) so a steady swipe moves
/// evenly; any other event sends them first.
///
/// On Linux, where neither Wayland nor X11 has native menus, it draws the
/// document's context menus in the document (`crate::drawn_menu`) and keeps
/// them modal as the native ones are elsewhere.
///
/// While an assistive technology reads the window, every frame that changed
/// the document sends the host its AccessKit tree (complete on activation;
/// the root `Window` node is named by the window title), and the actions it
/// requests go to the document ([`Ui::accessibility_action`]).
///
/// System drags over the window go to the document as its drag events, and
/// its answer
/// ([`InputState::drop_operation`](stencil_ui::input::InputState::drop_operation))
/// goes back to the host; the document's drags out
/// ([`Document::start_drag`](stencil_ui::Document::start_drag)) start on
/// the host after the event that requested them, and their end reaches the
/// source element as `DragEnd`.
///
/// ⌥⌘I (Ctrl+Shift+I off macOS) and F12 open and close the devtools on the
/// window ([`crate::devtools`]; an app that binds the toggle itself asks
/// through [`crate::System::toggle_devtools`]): a second window whose agent
/// the window serves after every update and wake, shows input first and feeds
/// frame timing, and which may override the document's media features and drive
/// its timeline.
///
/// The document's web views
/// ([`Document::embed_web`](stencil_ui::Document::embed_web)) are native
/// ones kept in step with their elements after every event, wake and frame
/// (after [`Doc::sync`], so its policy applies first): placed over the
/// element's box, hidden while it is out of sight or the app hides it,
/// navigated, focused and destroyed with the slot; what a page reports
/// reaches its element as `WebView` ([`Ui::web_event`]).
///
/// The document's [`System`](crate::System) requests go to the host after
/// every event, wake and frame; the system events the host delivers
/// (dialog answers under the runtime's dialog ids, notification clicks,
/// files and URLs to open, …) and the failures of its calls reach
/// [`Doc::system_event`]. A second launch's `--open-url` / `--open-file`
/// requests arrive as [`SystemEvent::OpenUrl`] / [`SystemEvent::OpenFiles`]
/// after its [`SystemEvent::SecondInstance`].
pub struct DocWindow<D: Doc> {
	/// GPU device, shared by every window of the process.
	pub(crate) gpu:         Rc<Gpu>,
	/// This window's renderer.
	pub(crate) renderer:    Renderer,
	/// Swapchain on the window (from [`PlatformApp::attached`] on).
	surface:                Option<Surface>,
	/// The surface may not show the document's last frame: before the first
	/// frame, after a resize, and after a frame that did not present. While
	/// it does and nothing changed, frames neither paint nor render.
	pub(crate) stale:       bool,
	/// The render options and clear color of the last frame rendered.
	look:                   Option<(stencil_ui::gfx::RenderOptions, stencil_ui::color::Rgba)>,
	/// The device's hung command buffers ([`Gpu::hangs`]) as of the last
	/// frame rendered: more after a frame reach [`Doc::gpu_hung`].
	hangs:                  u64,
	/// The device was lost ([`Gpu::lost`]) and the app told
	/// ([`Doc::gpu_lost`]): frames render no more, as each would fail.
	lost:                   bool,
	/// Where the window's GPU setup stands: an error in it refuses the
	/// window ([`Self::refuse`]).
	setup:                  Setup,
	/// Its place among the windows told of refused ones, from attach.
	told:                   Option<Told>,
	/// A frame drawn while the surface held every drawable, presented as
	/// soon as one comes back ([`PlatformApp::frame`]).
	held:                   Option<Held>,
	/// The app.
	pub(crate) doc:         D,
	/// Name for the control protocol's `target` (`main` for the first).
	pub(crate) name:        &'static str,
	/// The window title: the accessibility tree's root name.
	pub(crate) title:       String,
	/// An assistive technology just started reading the window: the next
	/// accessibility update is a complete tree.
	a11y_full:              bool,
	/// App time (ms) of the last accessibility update sent: deferrable
	/// changes wait until [`a11y::DEFER_MS`] after it.
	a11y_sent:              f64,
	/// The window shows the desktop (vibrancy, or a bare window's) through
	/// transparent pixels.
	pub(crate) transparent: bool,
	/// The traffic lights sit in the app's topbar (`--tl-inset` is synced).
	integrated:             bool,
	/// The host's window corner radius (pt) last seen (Linux client-side
	/// frames).
	#[cfg(target_os = "linux")]
	corners:                f64,
	/// The corner radius the document is clipped to: the host's, when the
	/// swapchain could turn translucent for the transparent corners, else 0.
	#[cfg(target_os = "linux")]
	rounded:                f32,
	/// Host clock (s) at attach; app time is ms since then.
	start:                  f64,
	/// App time (ms) of the last frame, kept monotonic.
	pub(crate) now:         f64,
	/// The document timeline over app time (`freeze-anims`, the devtools'
	/// playback rate).
	pub(crate) timeline:    Timeline,
	/// The system's appearance and accessibility settings as the host last
	/// reported them.
	pub(crate) settings:    SystemMedia,
	/// What the document was last told of them.
	applied:                Option<SystemMedia>,
	/// The devtools' overrides of [`DocWindow::settings`].
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) emulated:    stencil_devtools::Media,
	/// The devtools open on this window.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) devtools:    crate::devtools::State,
	/// Host state last pushed.
	synced:                 HostSync,
	/// The document's native web views.
	pub(crate) webviews:    WebViews,
	/// The document's tooltip overlay.
	tooltip:                TooltipLayer,
	/// Traffic-light inset (pt) last written to `--tl-inset`.
	inset:                  Option<f64>,
	/// Frame timing.
	pub(crate) perf:        perf::Perf,
	/// Input handling time (ms) since the last frame.
	input_ms:               f64,
	/// Thread CPU time (ms) of that input handling.
	input_cpu:              f64,
	/// An event is being injected by the control channel.
	injecting:              bool,
	/// The last pointer event was injected: its cursor shape is not pushed
	/// to the OS (the real pointer may be anywhere).
	synthetic_pointer:      bool,
	/// The latest host pointer move not yet dispatched, with its host event
	/// time: moves arrive faster than frames and each one hit-tests, so only
	/// the last one before a frame or any other event reaches the document.
	pending_move:           Option<(Event, Option<f64>)>,
	/// Host precise scrolls waiting for the frames that show them
	/// ([`crate::resample`]).
	scrolls:                Resampler,
	/// The control channel's per-window state.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) live:        Live<D>,
	/// The launch's open requests, delivered once the window attached.
	opens:                  Vec<SystemEvent>,
	/// Spell checking of the document's text fields.
	spelling:               crate::spelling::WindowSpelling,
	/// The context menu drawn in the document (Linux has no native ones).
	#[cfg(any(target_os = "linux", target_os = "android"))]
	drawn:                  DrawnMenu,
	/// The context menu a page asked for, until [`Self::sync_drawn_menu`]
	/// shows it (Linux).
	#[cfg(target_os = "linux")]
	page_menu_asked:        Option<PageMenu>,
	/// The page's context menu [`Self::drawn`] shows, when it shows one
	/// rather than the document's: its row goes to the page.
	#[cfg(target_os = "linux")]
	page_menu:              Option<PageMenu>,
}

thread_local! {
	/// The GPU device of this process's windows (the first window's), held
	/// by them: dropping a device in a thread-local destructor at exit would
	/// touch other, already destroyed thread-locals.
	static GPU: std::cell::RefCell<std::rc::Weak<Gpu>> = const { std::cell::RefCell::new(std::rc::Weak::new()) };
	/// The process's windows the GPU refused, and the windows to tell.
	static REFUSED: std::cell::RefCell<Refused> = const {
		std::cell::RefCell::new(Refused { refusals: Vec::new(), windows: Vec::new(), issued: 0 })
	};
}

/// Why the GPU refused a window ([`Doc::window_refused`]): it closed as it
/// opened, and the app runs on in its other windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
	/// The GPU ran out of memory setting it up.
	OutOfMemory,
	/// Its surface or GPU setup failed otherwise (the log has the error).
	Failed,
}

impl Refusal {
	/// The refusal `error` makes.
	const fn of(error: &stencil_ui::gfx::Error) -> Self {
		if matches!(error, stencil_ui::gfx::Error::OutOfMemory(_)) {
			Self::OutOfMemory
		} else {
			Self::Failed
		}
	}
}

/// Where a window's GPU setup stands.
enum Setup {
	/// Under way: building its renderer, surface and swapchain and drawing
	/// its first frames run under the device's error scopes
	/// ([`Gpu::error_scope`]) until a frame presents.
	Pending,
	/// Building its renderer failed ([`DocWindow::new`], with no host to
	/// close it): it is refused as it attaches.
	Failed(stencil_ui::gfx::Error),
	/// The GPU refused it ([`DocWindow::refuse`]): it closes, doing nothing
	/// more.
	Refused,
	/// A frame presented: GPU errors go to the device's log.
	Done,
}

/// What the process's windows know of the ones the GPU refused.
struct Refused {
	/// Each refusal so far, in order.
	refusals: Vec<Refusal>,
	/// The attached windows' wakes, by [`Told`] number.
	windows:  Vec<(u64, stencil_platform::Proxy)>,
	/// The last [`Told`] number given.
	issued:   u64,
}

/// A window's place among the windows told of refused ones
/// ([`Doc::window_refused`]); dropping it (the window closed) forgets it.
struct Told {
	/// Its number.
	id:   u64,
	/// The refusals it heard of, or that came before it attached.
	seen: usize,
}

impl Told {
	/// Registers a window woken through `proxy`.
	fn new(proxy: stencil_platform::Proxy) -> Self {
		REFUSED.with_borrow_mut(|r| {
			r.issued += 1;
			r.windows.push((r.issued, proxy));
			Self { id: r.issued, seen: r.refusals.len() }
		})
	}

	/// The next refusal it has not heard of.
	fn unheard(&mut self) -> Option<Refusal> {
		let refusal = REFUSED.with_borrow(|r| r.refusals.get(self.seen).copied())?;
		self.seen += 1;
		Some(refusal)
	}
}

impl Drop for Told {
	fn drop(&mut self) {
		let _ = REFUSED.try_with(|r| {
			if let Ok(mut r) = r.try_borrow_mut() {
				r.windows.retain(|(id, _)| *id != self.id);
			}
		});
	}
}

/// Opens another window showing `doc`, named `name` for the control
/// protocol's `target`, on the GPU device of the process's windows; call
/// from a [`Doc`] hook that has the [`Host`] (macOS, Linux, Windows).
///
/// On Windows a `material` applies only where that device presents through
/// `DirectComposition`, as for the first window.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn open<D: Doc>(
	host: &mut Host,
	doc: D,
	options: &WindowOptions,
	name: &'static str,
) -> stencil_platform::Window {
	let (gpu, options) = shared_gpu(options);
	let window = DocWindow::new(gpu, doc, &options).named(name);
	host.open_window(options, window)
}

/// [`open`] for another window of the app itself (Tern's New Window): its
/// world commands and `state` run on it, as on the main window, when its
/// document hands it a control line ([`Doc::control`]).
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn open_app<A: crate::App>(
	host: &mut Host,
	app: A,
	options: &WindowOptions,
	name: &'static str,
) -> stencil_platform::Window {
	let (gpu, options) = shared_gpu(options);
	let window = DocWindow::app(gpu, app, &options).named(name);
	host.open_window(options, window)
}

/// The GPU device of the process's windows, for another one, and `options`
/// as it draws them: on Windows a `material` applies only where that device
/// presents through `DirectComposition`.
#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn shared_gpu(options: &WindowOptions) -> (Rc<Gpu>, WindowOptions) {
	let gpu = GPU
		.with_borrow(std::rc::Weak::upgrade)
		.expect("a window exists");
	#[cfg(windows)]
	let options = WindowOptions {
		material: options.material.filter(|_| gpu.direct_composition()),
		..options.clone()
	};
	#[cfg(not(windows))]
	let options = options.clone();
	(gpu, options)
}

/// The document timeline over app time (ms): `freeze-anims` stops it, the
/// devtools' Animations drawer runs it slower or faster
/// ([`stencil_devtools::Clock`]); it stays continuous across both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
	/// App time (ms) the current rate runs from.
	from:   f64,
	/// Document time (ms) at `from`.
	at:     f64,
	/// Document ms per app ms.
	rate:   f64,
	/// Stopped at `at`.
	frozen: bool,
}

impl Default for Timeline {
	fn default() -> Self {
		Self { from: 0.0, at: 0.0, rate: 1.0, frozen: false }
	}
}

impl Timeline {
	/// Document time at app time `now` (not before the last change).
	pub(crate) fn at(&self, now: f64) -> f64 {
		if self.frozen {
			self.at
		} else {
			self.at + (now - self.from) * self.rate
		}
	}

	/// Whether it stands still (`freeze-anims`).
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) const fn frozen(&self) -> bool {
		self.frozen
	}

	/// Restarts the timeline's span at app time `now`.
	#[cfg(not(target_arch = "wasm32"))]
	fn rebase(&mut self, now: f64) {
		self.at = self.at(now);
		self.from = now;
	}

	/// Stops it at app time `now`.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn freeze(&mut self, now: f64) {
		self.rebase(now);
		self.frozen = true;
	}

	/// Runs it again from app time `now`.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn thaw(&mut self, now: f64) {
		self.rebase(now);
		self.frozen = false;
	}

	/// Runs it at `rate` × app time from app time `now` (negative: 0).
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn set_rate(&mut self, now: f64, rate: f64) {
		self.rebase(now);
		self.rate = rate.max(0.0);
	}

	/// App ms until document time advances by `ms`: `None` while it stands
	/// still.
	pub(crate) fn app_ms(&self, ms: f64) -> Option<f64> {
		(!self.frozen && self.rate > 0.0).then(|| ms / self.rate)
	}
}

/// The system's appearance and accessibility settings as a driver last
/// heard of them: the document follows them, except where the devtools'
/// Rendering drawer overrides one ([`SystemMedia::emulated`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemMedia {
	/// Dark appearance.
	pub(crate) dark: bool,
	/// Reduce Motion.
	pub(crate) reduce_motion: bool,
	/// Reduce Transparency.
	pub(crate) reduce_transparency: bool,
	/// Increase Contrast.
	pub(crate) increase_contrast: bool,
	/// Differentiate Without Color.
	pub(crate) differentiate_without_color: bool,
	/// The window has key focus (input, never [`SystemMedia::apply`]'d).
	pub(crate) focused: bool,
}

impl Default for SystemMedia {
	fn default() -> Self {
		Self {
			dark: false,
			reduce_motion: false,
			reduce_transparency: false,
			increase_contrast: false,
			differentiate_without_color: false,
			focused: true,
		}
	}
}

impl SystemMedia {
	/// Tells `doc` the settings that differ from `applied` (every one when
	/// `None`), then remembers them there.
	pub(crate) fn apply<D: Doc>(self, doc: &mut D, applied: &mut Option<Self>) {
		let old = applied.replace(self);
		let changed = |get: fn(&Self) -> bool| old.is_none_or(|old| get(&old) != get(&self));
		if changed(|m| m.dark) {
			Doc::appearance(doc, self.dark);
		}
		if changed(|m| m.reduce_motion) {
			Doc::reduce_motion(doc, self.reduce_motion);
		}
		if changed(|m| m.reduce_transparency) {
			Doc::reduce_transparency(doc, self.reduce_transparency);
		}
		if changed(|m| m.increase_contrast) {
			Doc::increase_contrast(doc, self.increase_contrast);
		}
		if changed(|m| m.differentiate_without_color) {
			Doc::differentiate_without_color(doc, self.differentiate_without_color);
		}
	}

	/// These settings with the devtools' overrides `media`.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn emulated(self, media: stencil_devtools::Media) -> Self {
		Self {
			dark: media.dark.unwrap_or(self.dark),
			reduce_motion: media.reduce_motion.unwrap_or(self.reduce_motion),
			reduce_transparency: media
				.reduce_transparency
				.unwrap_or(self.reduce_transparency),
			increase_contrast: media.increase_contrast.unwrap_or(self.increase_contrast),
			differentiate_without_color: media
				.differentiate_without_color
				.unwrap_or(self.differentiate_without_color),
			focused: media.focused.unwrap_or(self.focused),
		}
	}
}

/// A frame drawn while the surface held every drawable, waiting for one
/// ([`DocWindow::present_held`]).
struct Held {
	/// Its timing so far; presenting completes it.
	sample: perf::Sample,
	/// Host time (s) of the refresh it was drawn in: its place among the
	/// frame gaps.
	at:     f64,
	/// Whether animations asked for the frame after it.
	more:   bool,
	/// Whether the frame after it is wanted at the next refresh (the
	/// request it made went to waiting for a drawable).
	next:   bool,
	/// Whether web view geometry staged with it goes out as it presents.
	web:    bool,
	/// Its document time (ms).
	now:    f64,
}

/// Whether the window shows on screen: macOS may run frames for a window
/// out of sight (covered by others, minimized, its app hidden), whose layer
/// then refuses them.
#[cfg(target_os = "macos")]
fn on_screen(host: &Host) -> bool {
	host.visible()
}

/// Whether the window shows on screen: these hosts stop frames themselves
/// while it is minimized or suspended.
#[cfg(not(target_os = "macos"))]
const fn on_screen(_: &Host) -> bool {
	true
}

/// A [`Wake`](Wake) over the page's proxy: workers, sockets and
/// timers wake a document on the web the way they do in a native window.
#[cfg(target_arch = "wasm32")]
fn page_wake(proxy: stencil_platform::Proxy) -> Wake {
	/// The proxy, shareable the way a wake must be.
	struct PageProxy(stencil_platform::Proxy);
	// SAFETY: wasm32-unknown-unknown (no `atomics`) runs the page on one
	// thread, so the proxy never reaches another.
	#[expect(clippy::non_send_fields_in_send_ty, reason = "see the safety comment")]
	unsafe impl Send for PageProxy {}
	// SAFETY: as above: there is no second thread to share it with.
	unsafe impl Sync for PageProxy {}
	impl PageProxy {
		/// Schedules the app's wake.
		fn wake(&self) {
			self.0.wake();
		}
	}
	let proxy = PageProxy(proxy);
	Wake::new(move || proxy.wake())
}

impl<D: Doc> DocWindow<D> {
	/// Wraps `doc` for a window opened with `options` (a `material`, and on
	/// macOS, Linux and Windows
	/// [`Chrome::Bare`](stencil_platform::Chrome::Bare), makes the swapchain
	/// transparent).
	pub fn new(gpu: Rc<Gpu>, doc: D, options: &WindowOptions) -> Self {
		GPU.with_borrow_mut(|shared| {
			if shared.strong_count() == 0 {
				*shared = Rc::downgrade(&gpu);
			}
		});
		let scope = gpu.error_scope();
		let mut renderer = Renderer::new(&gpu);
		perf::launch_mark("renderer");
		let hangs = gpu.hangs();
		tracing::info!(gpu = %gpu.info, "rendering");
		let perf = perf::Perf::from_env();
		if perf.printing() {
			eprintln!("stencil-window: rendering on {}", gpu.info);
			if !renderer.set_gpu_timing(&gpu, true) {
				eprintln!("stencil-window: GPU timestamps unavailable; reporting CPU only");
			}
		}
		let setup = scope.end().map_or_else(Setup::Failed, |()| Setup::Pending);
		Self {
			gpu,
			renderer,
			surface: None,
			stale: true,
			look: None,
			hangs,
			lost: false,
			setup,
			told: None,
			held: None,
			doc,
			name: crate::MAIN,
			title: options.title.clone(),
			a11y_full: false,
			a11y_sent: f64::NEG_INFINITY,
			// macOS, Linux and Windows make a bare window translucent; elsewhere
			// it is a frameless opaque one.
			transparent: if cfg!(any(target_os = "macos", target_os = "linux", windows)) {
				options.translucent()
			} else {
				options.material.is_some()
			},
			integrated: !options.chrome.is_frameless(),
			#[cfg(target_os = "linux")]
			corners: 0.0,
			#[cfg(target_os = "linux")]
			rounded: 0.0,
			start: 0.0,
			now: 0.0,
			timeline: Timeline::default(),
			settings: SystemMedia::default(),
			applied: None,
			#[cfg(not(target_arch = "wasm32"))]
			emulated: stencil_devtools::Media::default(),
			#[cfg(not(target_arch = "wasm32"))]
			devtools: crate::devtools::State::Closed,
			synced: HostSync::default(),
			webviews: WebViews::default(),
			tooltip: TooltipLayer::default(),
			inset: None,
			perf,
			input_ms: 0.0,
			input_cpu: 0.0,
			injecting: false,
			synthetic_pointer: false,
			pending_move: None,
			scrolls: Resampler::default(),
			#[cfg(not(target_arch = "wasm32"))]
			live: Live::default(),
			opens: Vec::new(),
			spelling: crate::spelling::WindowSpelling::default(),
			#[cfg(any(target_os = "linux", target_os = "android"))]
			drawn: DrawnMenu::default(),
			#[cfg(target_os = "linux")]
			page_menu_asked: None,
			#[cfg(target_os = "linux")]
			page_menu: None,
		}
	}

	/// Delivers `opens` (the launch's [`SystemEvent::OpenUrl`] /
	/// [`SystemEvent::OpenFiles`]) to the document right after
	/// [`Doc::attached`].
	#[must_use]
	pub fn opening(mut self, opens: Vec<SystemEvent>) -> Self {
		self.opens = opens;
		self
	}

	/// Names the window for the control protocol's `target` command (a
	/// second window such as Reel's `popup`).
	#[must_use]
	pub const fn named(mut self, name: &'static str) -> Self {
		self.name = name;
		self
	}

	/// Document timeline time (ms) at the current app time.
	pub(crate) fn doc_now(&self) -> f64 {
		self.timeline.at(self.now)
	}

	/// An error scope over GPU work of the window's setup while it is under
	/// way ([`Setup::Pending`]).
	fn setup_scope(&self) -> Option<ErrorScope> {
		matches!(self.setup, Setup::Pending).then(|| self.gpu.error_scope())
	}

	/// Ends `scope` ([`Self::setup_scope`]); whether the window goes on, as
	/// an error refuses it ([`Self::refuse`]).
	fn setup_ok(&mut self, host: &mut Host, scope: Option<ErrorScope>) -> bool {
		match scope.map(ErrorScope::end) {
			Some(Err(error)) => {
				self.refuse(host, &error);
				false
			},
			_ => true,
		}
	}

	/// The GPU failed setting the window up (`error`, out of memory with
	/// many windows opening at once): it closes, dropping its app, and does
	/// nothing more meanwhile; the app runs on in its other windows, which
	/// are told ([`Doc::window_refused`]). A window that can't close (iOS,
	/// Android, the web) stays, drawing nothing.
	#[cfg_attr(
		not(any(target_os = "macos", target_os = "linux", windows)),
		expect(clippy::needless_pass_by_ref_mut, reason = "only a desktop window closes")
	)]
	fn refuse(&mut self, host: &mut Host, error: &stencil_ui::gfx::Error) {
		tracing::error!(
			window = self.name,
			gpu = %self.gpu.info,
			%error,
			"the gpu refused the window; it closes"
		);
		self.setup = Setup::Refused;
		self.surface = None;
		self.held = None;
		self.told = None;
		let refusal = Refusal::of(error);
		let wakes: Vec<stencil_platform::Proxy> = REFUSED.with_borrow_mut(|r| {
			r.refusals.push(refusal);
			r.windows.iter().map(|(_, proxy)| proxy.clone()).collect()
		});
		for wake in wakes {
			wake.wake();
		}
		#[cfg(any(target_os = "macos", target_os = "linux", windows))]
		host.close();
		#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
		let _ = host;
	}

	/// Tells the app of the windows the GPU refused since it last heard.
	fn tell_refused(&mut self) {
		while let Some(refusal) = self.told.as_mut().and_then(Told::unheard) {
			self.doc.window_refused(&self.gpu.info, refusal);
		}
	}

	/// Tells the document the system settings, with the devtools'
	/// overrides, that changed since it last heard.
	pub(crate) fn sync_media(&mut self) {
		#[cfg(not(target_arch = "wasm32"))]
		let media = self.settings.emulated(self.emulated);
		#[cfg(target_arch = "wasm32")]
		let media = self.settings;
		media.apply(&mut self.doc, &mut self.applied);
	}

	/// [`Doc::update`] to `now`, then the tooltip overlay. Returns whether
	/// another frame is needed.
	pub(crate) fn update_doc(&mut self, now: f64) -> bool {
		let more = self.doc.update(now);
		self.tooltip.sync(self.doc.ui()) || more
	}

	/// Brings the app clock to the host's current time before handlers run,
	/// so animations and timers they start begin now rather than at the
	/// (possibly long past) last frame, like the DOM's `document.timeline`.
	fn catch_up(&mut self, host: &Host) {
		self.now = ((host.now() - self.start) * 1000.0).max(self.now);
		let now = self.doc_now();
		self.doc.ui().now = now;
	}

	/// Publishes the traffic-light inset as `--tl-inset` on `:root` (0 in
	/// full screen and while the app draws its own) for topbars that pad
	/// their leading edge by it, and asks for the frame that shows a change.
	fn sync_inset(&mut self, host: &mut Host) {
		if !self.integrated {
			return;
		}
		let inset = host.traffic_lights_inset();
		if self.inset != Some(inset) {
			self.inset = Some(inset);
			let ui = self.doc.ui();
			let root = ui.root();
			ui.style(root).var("--tl-inset", Length::from(inset));
			host.request_frame();
		}
	}

	/// Follows the host's window corner radius (Linux client-side frames,
	/// 0 while square): rounded corners need a swapchain that composites
	/// with alpha, so it turns translucent while they are (and opaque again
	/// after, unless the window has a material). Without a translucent
	/// swapchain the corners stay square.
	#[cfg(target_os = "linux")]
	fn sync_corners(&mut self, host: &Host) {
		let radius = host.window_radius();
		if self.corners == radius {
			return;
		}
		self.corners = radius;
		let Some(surface) = &mut self.surface else {
			return;
		};
		let alpha = self.transparent || radius > 0.0;
		let applied = surface.set_opaque(&self.gpu, !alpha);
		self.rounded = if applied && radius > 0.0 {
			radius as f32
		} else {
			0.0
		};
	}

	/// The frame's clear color for `clear`, the window's background: with
	/// rounded corners the document fills and clips to the rounded viewport
	/// with it and the corners outside clear transparent.
	#[cfg(target_os = "linux")]
	fn round_corners(&mut self, host: &Host, clear: Rgba) -> Rgba {
		self.sync_corners(host);
		let corners =
			(self.rounded > 0.0).then_some(WindowCorners { radius: self.rounded, fill: clear });
		self.doc.ui().set_window_corners(corners);
		if corners.is_some() {
			Rgba::TRANSPARENT
		} else {
			clear
		}
	}

	/// Ends a turn that ran app code: delivers the events stencil-ui queued
	/// (Focus, Blur, Input, Scroll, …) that nothing delivered yet, and asks
	/// for a frame when handlers ran, as they may have changed the document.
	/// Input handling and a frame's update deliver what they queue; menu
	/// actions, system and host events, wakes and the post-update `sync`
	/// do not. Without this, a later input's handlers would run before the
	/// events an earlier turn queued, and a stale Focus would reach its
	/// handlers after focus moved on.
	fn deliver_queued(&mut self, host: &mut Host) {
		if Ui::dispatch_pending(&mut self.doc, D::ui) {
			host.request_frame();
		}
	}

	/// Feeds one input event to the document.
	pub(crate) fn dispatch(&mut self, event: InputEvent) -> bool {
		Ui::handle_input(&mut self.doc, D::ui, event)
	}

	/// Pushes document state (the cursor unless the pointer is injected), the
	/// app's queued effects, its web views and its menu changes to the host.
	/// A drag out requested by an injected event stays with the control
	/// channel (the host can only drag from a real press), which ends it with
	/// `drag-end`; on iOS and Android, which drag nothing out of the window,
	/// the document carries a real press's drag itself ([`Ui::drag_inside`]).
	fn sync(&mut self, host: &mut Host) {
		#[cfg(target_os = "linux")]
		self.paste_primary(host);
		// Elsewhere there is no primary selection to paste.
		#[cfg(not(target_os = "linux"))]
		{
			self.doc.ui().input.paste_primary = false;
		}
		let cursor = !self.synthetic_pointer;
		if self.injecting {
			self.doc.ui().input.start_drag_request();
		}
		#[cfg(any(target_os = "ios", target_os = "android"))]
		if Ui::drag_inside(&mut self.doc, D::ui) {
			host.request_frame();
		}
		// A browser drags out only from the mouse or pen press it is
		// delivering; one asked for later (past a move threshold, as pane and
		// file drags are) or from a finger is carried inside the page.
		#[cfg(target_arch = "wasm32")]
		if !host.drags_out() && Ui::drag_inside(&mut self.doc, D::ui) {
			host.request_frame();
		}
		self.synced.push(host, self.doc.ui(), cursor);
		self.doc.sync(host);
		// The document may have traded the native traffic lights for its own.
		self.sync_inset(host);
		if self.webviews.sync(host, self.doc.ui()) {
			host.request_frame();
		}
		self.deliver_inspectors(host);
		self.push_web_calls(host);
		#[cfg(any(target_os = "linux", target_os = "android"))]
		self.sync_drawn_menu(host);
		if let Some(menus) = self.doc.menus() {
			menus.push(host);
		}
		self.push_system(host);
	}

	/// Pastes the primary selection where the document asked for it
	/// ([`InputState::paste_primary`](stencil_ui::input::InputState::paste_primary),
	/// a middle click): its text goes to the focused element like a paste.
	#[cfg(target_os = "linux")]
	fn paste_primary(&mut self, host: &mut Host) {
		if std::mem::take(&mut self.doc.ui().input.paste_primary)
			&& let Some(text) = host.primary_text()
			&& self.dispatch(InputEvent::Paste(text))
		{
			host.request_frame();
		}
	}

	/// Ends the drawn context menu that closed itself
	/// ([`Self::drawn_menu_ended`]), shows the one a page asked for (Linux),
	/// then shows or closes the one the document asks for, taking the
	/// request from [`crate::Menus::push`].
	#[cfg(any(target_os = "linux", target_os = "android"))]
	fn sync_drawn_menu(&mut self, host: &mut Host) {
		if let Some(ended) = self.drawn.ended(self.doc.ui()) {
			#[cfg(target_os = "linux")]
			self.drawn_menu_ended(host, ended.chosen);
			#[cfg(target_os = "android")]
			host.end_drawn_menu(ended.chosen);
		}
		#[cfg(target_os = "linux")]
		if let Some(page) = self.page_menu_asked.take() {
			let rows = menu::resolve(&page.menu(), Target::Linux, &self.title);
			let at = [page.what.at.x as f32, page.what.at.y as f32];
			self.end_drawn_menu(host);
			self.drawn.open(self.doc.ui(), rows, at);
			self.page_menu = Some(page);
			host.set_drawn_menu(true);
			host.request_frame();
		}
		let Some(menus) = self.doc.menus() else {
			return;
		};
		let open = match menus.take_request() {
			None => return,
			// The document's menu is not the one showing.
			#[cfg(target_os = "linux")]
			Some(Request::Close) if self.page_menu.is_some() => return,
			Some(Request::Close) => None,
			Some(Request::Open(popup)) => {
				Some((menu::resolve(&popup.menu, Target::Linux, &self.title), popup.at))
			},
		};
		self.end_drawn_menu(host);
		if let Some((rows, at)) = open {
			self.drawn.open(self.doc.ui(), rows, at);
			#[cfg(target_os = "linux")]
			host.set_drawn_menu(true);
		}
		host.request_frame();
	}

	/// Removes the drawn context menu, if one shows, and ends it without a
	/// choice: `MenuClosed` follows from the host (on Linux, for the
	/// document's menu: [`Self::drawn_menu_ended`]).
	#[cfg(any(target_os = "linux", target_os = "android"))]
	fn end_drawn_menu(&mut self, host: &mut Host) {
		if self.drawn.close(self.doc.ui()) {
			#[cfg(target_os = "linux")]
			self.drawn_menu_ended(host, None);
			#[cfg(target_os = "android")]
			host.end_drawn_menu(None);
		}
	}

	/// The drawn context menu ended, with row `chosen` or none: the pages
	/// take input again, and a page's row is carried out on the page
	/// ([`Self::run_page_menu`]); the document's menu ends through the
	/// host, whose `MenuClosed` (and the row's action) follows.
	#[cfg(target_os = "linux")]
	fn drawn_menu_ended(&mut self, host: &mut Host, chosen: Option<menu::Command>) {
		host.set_drawn_menu(false);
		if let Some(page) = self.page_menu.take() {
			if let Some(chosen) = chosen {
				self.run_page_menu(host, &page, &chosen);
			}
			return;
		}
		host.end_drawn_menu(chosen);
	}

	/// Carries row `chosen` of the context menu `page` asked for out on its
	/// page: an Edit command as its key would, history, loading the link,
	/// opening it as the page's new window would (to the element, like a
	/// `target="_blank"` link), the clipboard or the Web Inspector.
	#[cfg(target_os = "linux")]
	fn run_page_menu(&mut self, host: &mut Host, page: &PageMenu, chosen: &menu::Command) {
		let Some(action) = page.action(chosen) else {
			return;
		};
		let id = page.view;
		tracing::debug!(id = id.0, "page context menu row chosen");
		match action {
			PageAction::Edit(command) => host.webview_edit(id, command),
			PageAction::Go(nav) => host.webview_go(id, nav),
			PageAction::Load(url) => host.webview_navigate(id, &url),
			PageAction::Copy(url) => host.set_clipboard_text(&url),
			PageAction::NewWindow(url) => {
				if let Some(node) = self.webviews.node(id) {
					let event = stencil_ui::WebEvent::NewWindow(url);
					Ui::web_event(&mut self.doc, D::ui, node, event);
				}
			},
			PageAction::Inspect => {
				if let Some(node) = self.webviews.node(id)
					&& let Some(inspector) = host.inspect_webview(id)
				{
					let event = stencil_ui::WebEvent::Inspector(convert::web_inspector(inspector));
					Ui::web_event(&mut self.doc, D::ui, node, event);
				}
			},
		}
	}

	/// Closes the shown context menu (the host's, or on Linux and Android
	/// the drawn one); `MenuClosed` follows.
	#[cfg(not(target_arch = "wasm32"))]
	#[cfg_attr(
		not(any(target_os = "linux", target_os = "android")),
		expect(
			clippy::unused_self,
			clippy::needless_pass_by_ref_mut,
			reason = "only the drawn menu (Linux, Android) needs `self`"
		)
	)]
	pub(crate) fn close_popup(&mut self, host: &mut Host) {
		#[cfg(any(target_os = "linux", target_os = "android"))]
		self.end_drawn_menu(host);
		#[cfg(not(any(target_os = "linux", target_os = "android")))]
		host.close_popup_menu();
	}

	/// Tells each element whose Web Inspector opened somewhere other than a
	/// window of its own where it is ([`stencil_ui::WebEvent::Inspector`]).
	fn deliver_inspectors(&mut self, host: &mut Host) {
		for (node, inspector) in self.webviews.take_inspectors() {
			let event = stencil_ui::WebEvent::Inspector(convert::web_inspector(inspector));
			if Ui::web_event(&mut self.doc, D::ui, node, event) {
				host.request_frame();
			}
		}
	}

	/// Tells the document which elements' web views just opened, then hands
	/// its queued web calls to their pages, answering at once the ones the
	/// host answers without the page (an element showing no page among
	/// them). Calls queued in answer go out in the same round; ones left
	/// after a few rounds wait for the next frame.
	fn push_web_calls(&mut self, host: &mut Host) {
		/// Rounds of calls queued in answer to answers before the rest waits.
		const ROUNDS: usize = 8;
		for node in self.webviews.take_opened() {
			self.doc.web_report(node, WebReport::Opened);
		}
		for (node, call) in self.webviews.take_orphans() {
			let result = Err(String::from("the page closed"));
			self.web_report(node, WebReport::Answer { call, result });
		}
		for _ in 0..ROUNDS {
			let Some(calls) = self.doc.web_calls() else {
				return;
			};
			let queued = calls.take();
			if queued.is_empty() {
				return;
			}
			for (node, call, op) in queued {
				let answered = match self.webviews.id_of(node) {
					Some(id) => {
						let answer = host.webview_call(id, call, op);
						if answer.is_none() {
							self.webviews.await_answer(id, node, call);
						}
						answer
					},
					None => Some(Err(String::from("the element shows no page"))),
				};
				if let Some(result) = answered {
					self
						.doc
						.web_report(node, WebReport::Answer { call, result });
				}
			}
		}
		host.request_frame();
	}

	/// Pushes the document's [`System`](crate::System) requests (secure input
	/// following window focus and a focused password field), keeps the
	/// accessibility root's name on its title, and reports failed calls and
	/// worker-thread results to the document (pushing what it requests in
	/// answer).
	fn push_system(&mut self, host: &mut Host) {
		loop {
			let ui = self.doc.ui();
			let (focused, password) = (ui.window_focused(), ui.password_focused());
			let Some(system) = self.doc.system() else {
				return;
			};
			system.sync_secure_input(focused, password);
			system.push(host);
			if let Some(title) = system.title()
				&& self.title != title
			{
				title.clone_into(&mut self.title);
			}
			#[cfg(not(target_arch = "wasm32"))]
			let devtools = system.take_devtools();
			let events = system.take_events();
			#[cfg(not(target_arch = "wasm32"))]
			if devtools {
				self.toggle_devtools(host);
			}
			if events.is_empty() {
				return;
			}
			for event in &events {
				self.doc.system_event(event);
			}
		}
	}

	/// A system event from the host: to [`Doc::system_event`] through the
	/// document's [`System`](crate::System) (dialog answers under their
	/// runtime ids). Answers to dialogs it did not open go to
	/// [`Doc::host_event`] as the platform sent them.
	fn system_event(&mut self, host: &mut Host, event: SystemEvent) -> bool {
		let event = match self.doc.system() {
			Some(system) => system.received(host, event),
			None if matches!(event, SystemEvent::Dialog { .. }) => Err(event),
			None => Ok(event),
		};
		match event {
			Ok(event) => {
				self.doc.system_event(&event);
				true
			},
			Err(SystemEvent::Dialog { id, result }) => {
				self.doc.host_event(host, &Event::Dialog { id, result })
			},
			Err(_) => false,
		}
	}

	/// Web view `id` reported `event`: to the element it fills. A still
	/// becomes an image of the document the element owns (dropped again
	/// when the element is gone).
	fn web_event(&mut self, id: WebViewId, event: WebViewEvent) -> bool {
		let Some(node) = self.webviews.node(id) else {
			return false;
		};
		let event = match convert::web_event(event) {
			convert::WebIn::Event(event) => event,
			convert::WebIn::Report(report) => {
				if let WebReport::Answer { call, .. } = &report {
					self.webviews.answered(id, *call);
				}
				self.web_report(node, report);
				return true;
			},
			// Shown by the sync that follows ([`Self::sync_drawn_menu`]).
			#[cfg(target_os = "linux")]
			convert::WebIn::Menu(what) => {
				self.page_menu_asked = Some(PageMenu { view: id, what });
				return true;
			},
			// Only Linux pages ask: the other hosts show the engine's menu.
			#[cfg(not(target_os = "linux"))]
			convert::WebIn::Menu(_) => return false,
			convert::WebIn::Still(still) => {
				let size = [still.width, still.height];
				let key = self.doc.ui().add_image(stencil_ui::gfx::ImageData {
					width:  still.width,
					height: still.height,
					format: stencil_ui::gfx::ImageFormat::Rgba8Premul,
					bytes:  still.rgba,
				});
				let delivered =
					Ui::web_event(&mut self.doc, D::ui, node, stencil_ui::WebEvent::Snapshot {
						key,
						size,
					});
				// The slot owns it from here; without one nothing does.
				let ui = self.doc.ui();
				if ui
					.web_slot(node)
					.and_then(|s| s.still)
					.is_none_or(|(kept, _)| kept != key)
				{
					ui.remove_image(key);
				}
				return delivered;
			},
		};
		Ui::web_event(&mut self.doc, D::ui, node, event)
	}

	/// Element `node`'s page reported `report`: to the document, except the
	/// answers to the control channel's own calls, which go to it alone.
	fn web_report(&mut self, node: stencil_ui::NodeId, report: WebReport) {
		#[cfg(not(target_arch = "wasm32"))]
		let Some(report) = self.live.web_report(node, report) else {
			return;
		};
		self.doc.web_report(node, report);
	}

	/// The context menu closed: forgets it, releases the pointer button the
	/// menu's tracking loop swallowed, then tells the document.
	fn menu_closed(&mut self) {
		if let Some(menus) = self.doc.menus() {
			menus.forget_popup();
		}
		if let Some(release) = swallowed_release(self.doc.ui()) {
			self.dispatch(release);
		}
		self.doc.menu_closed();
	}

	/// The drag out of the window ended with `op`: releases the pointer
	/// button the drag loop swallowed, then tells the source element. The
	/// macOS and Windows hosts deliver that release themselves right before
	/// `DragEnded`, so this is a backstop for hosts that do not (it finds no
	/// button down otherwise).
	fn drag_ended(&mut self, op: Option<stencil_platform::DropOp>) -> bool {
		if let Some(release) = swallowed_release(self.doc.ui()) {
			self.dispatch(release);
		}
		translate(Event::DragEnded(op)).is_some_and(|end| self.dispatch(end))
	}

	/// Delivers an event through [`PlatformApp::event`] as injected by the
	/// control channel.
	#[cfg(not(target_arch = "wasm32"))]
	pub(crate) fn inject(&mut self, host: &mut Host, event: Event) -> bool {
		self.injecting = true;
		let handled = PlatformApp::event(self, host, event);
		self.injecting = false;
		handled
	}

	/// [`PlatformApp::event`] for events the document may handle: presses
	/// on `app-region: drag` areas move the window (a double click zooms it
	/// like a titlebar). `time` is the event's host time, when known.
	fn input(&mut self, host: &mut Host, event: Event, time: Option<f64>) -> bool {
		#[cfg(any(target_os = "linux", target_os = "android"))]
		match self.drawn.route(self.doc.ui(), &event) {
			Route::Pass => {},
			Route::Swallow => return true,
			Route::Dismiss { deliver } => {
				self.end_drawn_menu(host);
				if !deliver {
					return true;
				}
			},
		}
		// Linux title bars drawn by the app: a right-click opens the
		// compositor's window menu.
		#[cfg(target_os = "linux")]
		if let Event::PointerDown { pos, button: MouseButton::Right, .. } = event
			&& self.doc.ui().drag_region_at(pos.x as f32, pos.y as f32)
		{
			host.show_window_menu(pos);
			return true;
		}
		if let Event::PointerDown { pos, button: MouseButton::Left, mods, clicks, pointer } = event {
			let (x, y) = (pos.x as f32, pos.y as f32);
			if self.doc.ui().drag_region_at(x, y) {
				if clicks == 2 {
					host.titlebar_double_click();
				} else {
					host.begin_window_drag();
				}
				// The native drag loop swallows the mouse-up.
				let (button, pointer, mods) =
					(PointerButton::Primary, convert::pointer(pointer), modifiers(mods));
				self.dispatch(InputEvent::PointerUp { x, y, button, pointer, mods });
				return true;
			}
		}
		let time = time.filter(|_| !self.injecting);
		// Predictions belong to the contact move being delivered (deferred
		// hover moves would read a later event's).
		let predicted =
			if !self.injecting && matches!(event, Event::PointerMove { pressed: true, .. }) {
				host.predicted()
			} else {
				Vec::new()
			};
		#[cfg(any(target_os = "ios", target_os = "android"))]
		let touch_down = matches!(event, Event::PointerDown {
			pointer: stencil_platform::Pointer { kind: stencil_platform::PointerKind::Touch, .. },
			..
		});
		let handled = translate(event).is_some_and(|input| {
			#[cfg(not(target_arch = "wasm32"))]
			if self.intercept_devtools(host, &input) {
				return true;
			}
			if let Some(secs) = time {
				let at = self.doc_time(secs);
				self.doc.ui().set_input_time(at);
			}
			if !predicted.is_empty() {
				let samples = predicted
					.iter()
					.map(|s| PointerSample {
						x:        s.pos.x as f32,
						y:        s.pos.y as f32,
						pressure: s.pressure,
						tilt:     s.tilt,
						time:     self.doc_time(s.time),
					})
					.collect();
				self.doc.ui().set_predicted(samples);
			}
			self.dispatch(input)
		});
		// iOS recognizes pinches itself: it hands further fingers over raw
		// where the document asks for them (`touch-action`).
		#[cfg(any(target_os = "ios", target_os = "android"))]
		if touch_down {
			host.set_raw_touches(self.doc.ui().input.raw_touches());
		}
		handled
	}

	/// Host time `secs` (the host clock, like [`Host::now`]) on the document
	/// timeline, in ms: frozen time while the timeline is frozen.
	fn doc_time(&self, secs: f64) -> f64 {
		self.timeline.at((secs - self.start) * 1000.0)
	}

	/// Presents the frame the renderer drew, sending web view geometry staged
	/// with it (`web`) in the Core Animation transaction it presents in,
	/// where the host has one, so a page never moves a frame ahead of its
	/// chrome. Keeps [`Self::stale`] and the next frame's request in step
	/// with what became of it. `now`: its document time (ms).
	fn present(&mut self, host: &mut Host, web: bool, now: f64) {
		let Some(surface) = self.surface.as_mut() else {
			return;
		};
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		if web {
			surface.set_present_with_transaction(true);
			host.begin_geometry();
		}
		if web {
			self.webviews.push(host);
			if let Some(due) = self.webviews.still_due() {
				host.request_frame_after(((due - now) / 1000.0).max(0.0));
			}
		}
		let presented = self
			.renderer
			.present(&self.gpu, surface)
			.unwrap_or_else(|err| {
				tracing::warn!(error = %err, "frame skipped");
				Presented::Hidden
			});
		// Not on screen: the next frame renders again, changed or not.
		self.stale = presented != Presented::Shown;
		// The window is up once its first frame shows.
		if presented == Presented::Shown && matches!(self.setup, Setup::Pending) {
			self.setup = Setup::Done;
		}
		#[cfg(target_os = "android")]
		host.startup_frame(presented == Presented::Shown);
		if presented == Presented::Late {
			self.perf.deferred();
			host.request_frame();
		}
		// Glyphs the atlas had no room for draw next frame, which makes
		// room: render it even when nothing else changes.
		if self.renderer.missing_glyphs() {
			self.stale = true;
			host.request_frame();
		}
		if web {
			#[cfg(any(target_os = "macos", target_os = "ios"))]
			{
				host.commit_geometry();
				surface.set_present_with_transaction(host.live_resizing());
			}
			let in_step = presented == Presented::Shown && host.webviews_in_step();
			self.webviews.committed(in_step);
		}
	}

	/// Presents `held` now that the surface has a drawable free, and asks
	/// for the frame after it when it wanted one.
	fn present_held(&mut self, host: &mut Host, held: Held) {
		let _frame = tracing::trace_span!("present_held").entered();
		let Held { mut sample, at, more, next, web, now } = held;
		let scope = self.setup_scope();
		self.present(host, web, now);
		if !self.setup_ok(host, scope) {
			return;
		}
		sample.web = web;
		sample.gfx = self.renderer.frame_timings();
		self.record(sample, at, more);
		#[cfg(not(target_arch = "wasm32"))]
		if self.perf.frames() == 1 {
			host.proxy().wake();
		}
		if next {
			host.request_frame();
		}
	}

	/// Records a presented frame's `sample` for the perf summary and the
	/// devtools: `at` is the host time (s) of the refresh it was drawn in,
	/// `more` whether it asked for the next.
	fn record(&mut self, sample: perf::Sample, at: f64, more: bool) {
		let gpu = self.renderer.take_gpu_times();
		#[cfg(not(target_arch = "wasm32"))]
		self.devtools_frame(&sample, gpu.last().copied());
		self.perf.record(sample, &gpu, Some(at), more);
	}

	/// Dispatches the pointer move held back by [`PlatformApp::event`], if
	/// any, so it reaches the document before what follows it.
	fn flush_move(&mut self, host: &mut Host) {
		if let Some((event, time)) = self.pending_move.take() {
			self.timed(host, event, time);
		}
	}

	/// Dispatches the precise scrolls the current frame shows, or all of
	/// them after [`Resampler::flush`].
	fn send_scrolls(&mut self, host: &mut Host) {
		while let Some(report) = self.scrolls.next() {
			self.timed(host, report.event(), Some(report.time));
		}
	}

	/// [`Self::handle`], adding its wall and CPU time to the input time the
	/// next frame's sample reports.
	fn timed(&mut self, host: &mut Host, event: Event, time: Option<f64>) -> bool {
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let span = tracing::trace_span!("input").entered();
		let handled = self.handle(host, event, time);
		drop(span);
		self.input_ms += start.elapsed().as_secs_f64() * 1000.0;
		self.input_cpu += perf::thread_cpu_ms() - cpu;
		handled
	}

	/// Dispatches one platform event (see [`PlatformApp::event`]) that
	/// happened at host time `time`, when known.
	fn handle(&mut self, host: &mut Host, event: Event, time: Option<f64>) -> bool {
		if matches!(
			event,
			Event::PointerMove { .. }
				| Event::PointerDown { .. }
				| Event::PointerUp { .. }
				| Event::PointerCancel { .. }
				| Event::Scroll { .. }
				| Event::Magnify { .. }
				| Event::Rotate { .. }
				| Event::SmartMagnify { .. }
				| Event::Swipe { .. }
				| Event::FingerSwipe { .. }
				| Event::Pressure { .. }
		) {
			self.synthetic_pointer = self.injecting;
		}
		self.catch_up(host);
		if matches!(event, Event::CloseRequested) {
			tracing::info!(window = self.name, "window close requested");
		}
		let event = match convert::system_event(event) {
			Ok(SystemEvent::SecondInstance { args, cwd }) => {
				let mut handled = false;
				for event in crate::system::second_instance(args, cwd) {
					handled |= self.system_event(host, event);
				}
				return handled;
			},
			Ok(system) => return self.system_event(host, system),
			Err(event) => event,
		};
		#[cfg(not(target_arch = "wasm32"))]
		if self.name != crate::devtools::NAME
			&& let Some(toggle) = crate::devtools::toggle_key(&event)
			&& self.doc.devtools_shortcut()
		{
			if toggle {
				self.toggle_devtools(host);
			}
			return true;
		}
		if let Event::WindowFocus(on) = event {
			self.settings.focused = on;
			// The user may have just granted a permission in System Settings.
			if on && let Some(system) = self.doc.system() {
				system.refresh();
			}
		}
		match event {
			Event::ReduceMotion(on) => {
				self.settings.reduce_motion = on;
				self.sync_media();
				true
			},
			Event::ReduceTransparency(on) => {
				self.settings.reduce_transparency = on;
				self.sync_media();
				true
			},
			Event::IncreaseContrast(on) => {
				self.settings.increase_contrast = on;
				self.sync_media();
				true
			},
			Event::DifferentiateWithoutColor(on) => {
				self.settings.differentiate_without_color = on;
				self.sync_media();
				true
			},
			Event::Appearance { dark } => {
				self.settings.dark = dark;
				self.sync_media();
				true
			},
			// The devtools hold the document's focus where they set it.
			#[cfg(not(target_arch = "wasm32"))]
			Event::WindowFocus(_) if self.emulated.focused.is_some() => true,
			Event::Fullscreen(_) => {
				self.sync_inset(host);
				self.doc.host_event(host, &event)
			},
			Event::Menu(id) => {
				tracing::debug!(%id, "menu action");
				self.doc.menu_action(&id);
				true
			},
			Event::MenuClosed => {
				self.menu_closed();
				true
			},
			Event::TrayClick => {
				self.doc.tray_clicked();
				true
			},
			// The event path requests the frame that sends the tree.
			Event::AccessibilityActive(active) => {
				self.a11y_full = active;
				true
			},
			Event::AccessibilityAction(request) => {
				Ui::accessibility_action(&mut self.doc, D::ui, &request)
			},
			Event::WebView { id, event } => self.web_event(id, event),
			ref other if self.doc.host_event(host, other) => true,
			Event::Command(EditCommand::Paste) => {
				if self.doc.paste(&*host) {
					return true;
				}
				host
					.clipboard_text()
					.is_some_and(|text| self.dispatch(InputEvent::Paste(text)))
			},
			Event::DragEnter { .. } | Event::DragOver { .. } => {
				let handled = self.input(host, event, time);
				let op = self.doc.ui().input.drop_operation();
				host.set_drop_operation(op.map(host_drop_op));
				handled
			},
			Event::DragEnded(op) => self.drag_ended(op),
			Event::FindTextFields { rect } => {
				let fields = convert::text_fields(self.doc.ui(), rect);
				host.set_text_fields(&fields);
				!fields.is_empty()
			},
			Event::FocusTextField { id, at } => convert::text_field_node(self.doc.ui(), id)
				.is_some_and(|node| {
					self.dispatch(InputEvent::FocusField { node, x: at.x as f32, y: at.y as f32 })
				}),
			other => self.input(host, other, time),
		}
	}
}

impl<D: Doc> PlatformApp for DocWindow<D> {
	fn attached(&mut self, host: &mut Host) {
		crate::perf::launch_mark("attached");
		if matches!(self.setup, Setup::Failed(_)) {
			if let Setup::Failed(error) = std::mem::replace(&mut self.setup, Setup::Refused) {
				self.refuse(host, &error);
			}
			return;
		}
		let scope = self.setup_scope();
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		// SAFETY: the host's CAMetalLayer lives until its window closes, which
		// ends this app and drops the surface first.
		let surface = unsafe { Surface::from_metal_layer(&self.gpu, host.metal_layer()) };
		#[cfg(windows)]
		// SAFETY: the host's window outlives this app, which owns the surface.
		let surface = unsafe { Surface::from_hwnd(&self.gpu, host.hwnd()) };
		#[cfg(target_os = "linux")]
		let surface = match host.gpu_surface() {
			// SAFETY: the connection lives for the process, and the window's
			// surface until it closes, which ends this app and drops the GPU
			// surface first.
			stencil_platform::GpuSurface::Wayland { display, surface } => unsafe {
				Surface::from_wayland(&self.gpu, display, surface)
			},
			// SAFETY: as above, for the X window.
			stencil_platform::GpuSurface::Xcb { connection, screen, window } => unsafe {
				Surface::from_xcb(&self.gpu, connection, screen, window)
			},
		};
		#[cfg(target_os = "android")]
		// SAFETY: the activity's window lives until `surface_destroyed`, which
		// drops the surface first.
		let surface = unsafe { Surface::from_android_window(&self.gpu, host.native_window()) };
		#[cfg(target_arch = "wasm32")]
		let surface = Surface::from_canvas(&self.gpu, host.canvas());
		let surface = surface.map(|mut surface| {
			// An opaque swapchain ignores alpha: clearing it transparent
			// would show black, so the background composites over white.
			if self.transparent && !surface.set_opaque(&self.gpu, false) {
				tracing::warn!("no transparent swapchain; the window stays opaque");
				self.transparent = false;
			}
			surface
		});
		match scope.map_or(Ok(()), ErrorScope::end).and(surface) {
			Ok(surface) => self.surface = Some(surface),
			Err(error) => {
				self.refuse(host, &error);
				return;
			},
			Err(err) => panic!("stencil-window: cannot create the window surface: {err}"),
		}
		self.told = Some(Told::new(host.proxy()));
		self.start = host.now();
		self.settings = SystemMedia {
			dark: host.dark_appearance(),
			reduce_motion: host.reduce_motion(),
			reduce_transparency: host.reduce_transparency(),
			increase_contrast: host.increase_contrast(),
			differentiate_without_color: host.differentiate_without_color(),
			focused: self.doc.ui().window_focused(),
		};
		// Wayland ends touchpad scrolls at `axis_stop` without momentum, and
		// UIKit an iPad trackpad's when the fingers lift: the document coasts
		// them on.
		self.doc.ui().kinetic_wheel = cfg!(any(target_os = "linux", target_os = "ios"));
		// Apple Pencil and Android styluses draw right on the screen: they
		// scroll and tap as fingers do.
		self.doc.ui().direct_pens = cfg!(any(target_os = "ios", target_os = "android"));
		// UIKit shows the edit menu a long press on text offers Copy in.
		self.doc.ui().edit_menus = cfg!(target_os = "ios");
		self.sync_inset(host);
		self.doc.gpu(&self.gpu.info);
		#[cfg(not(target_arch = "wasm32"))]
		{
			let proxy = host.proxy();
			let wake = Wake::new(move || proxy.wake());
			self.spelling.attach(self.doc.ui(), wake.clone());
			self.doc.waker(wake);
			self.live.registration = crate::live::register(self.name, host.proxy());
		}
		#[cfg(target_arch = "wasm32")]
		self.doc.waker(page_wake(host.proxy()));
		self.sync_media();
		if let Some(system) = self.doc.system() {
			system.attach(host);
		}
		self.doc.attached(host);
		for open in std::mem::take(&mut self.opens) {
			self.system_event(host, open);
		}
		#[cfg(not(target_arch = "wasm32"))]
		self.pump(host);
		self.deliver_queued(host);
		crate::perf::launch_mark("hooks");
		host.request_frame();
	}

	#[cfg(target_os = "android")]
	fn surface_destroyed(&mut self, _host: &mut Host) {
		self.surface = None;
	}

	#[cfg(target_os = "android")]
	fn surface_created(&mut self, host: &mut Host) {
		if matches!(self.setup, Setup::Refused) {
			return;
		}
		// SAFETY: as in `attached`.
		match unsafe { Surface::from_android_window(&self.gpu, host.native_window()) } {
			Ok(surface) => {
				self.surface = Some(surface);
				self.stale = true;
			},
			Err(err) => tracing::error!(%err, "cannot create the window surface again"),
		}
	}

	fn resized(&mut self, host: &mut Host, size: Size, scale: f64) {
		if matches!(self.setup, Setup::Refused) {
			return;
		}
		self.stale = true;
		// Drawn for the old size: the next frame draws for the new one.
		self.held = None;
		self
			.doc
			.ui()
			.set_viewport(size.width as f32, size.height as f32, scale as f32);
		let scope = self.setup_scope();
		if let Some(surface) = &mut self.surface {
			#[cfg(not(target_os = "android"))]
			{
				let px = |v: f64| (v * scale).round() as u32;
				surface.configure(&self.gpu, px(size.width), px(size.height));
			}
			#[cfg(target_os = "android")]
			{
				let [width, height] = host.surface_size();
				surface.set_content_rect(host.content_rect());
				if surface.size() != (width, height) {
					surface.configure(&self.gpu, width, height);
				}
			}
			#[cfg(target_os = "macos")]
			surface.set_present_with_transaction(host.live_resizing());
		}
		if !self.setup_ok(host, scope) {
			return;
		}
		#[cfg(target_os = "linux")]
		self.sync_corners(host);
		self.sync_inset(host);
	}

	fn frame(&mut self, host: &mut Host, time: FrameTime) {
		if matches!(self.setup, Setup::Refused) {
			return;
		}
		// The display has not taken the frames already presented: asking for
		// a drawable would block the main thread, and input with it, until it
		// does. One comes back as the display shows a frame, which can be
		// most of a refresh after this callback, and the frame due then has
		// only what is left of that refresh. So the frame draws now and is
		// held; only its copy into the drawable waits for one
		// (`Self::present_held`).
		#[cfg(any(target_os = "macos", target_os = "ios"))]
		let full = self.surface.is_some() && !host.can_present();
		#[cfg(not(any(target_os = "macos", target_os = "ios")))]
		let full = false;
		if let Some(held) = self.held.take() {
			if full {
				self.held = Some(held);
				self.perf.deferred();
				#[cfg(any(target_os = "macos", target_os = "ios"))]
				host.request_frame_when_presentable();
			} else {
				self.present_held(host, held);
			}
			return;
		}
		let _frame = tracing::trace_span!("frame").entered();
		self.flush_move(host);
		self.scrolls.frame(time.now, time.target);
		self.send_scrolls(host);
		self.perf.turn();
		let ms = |since: Instant| since.elapsed().as_secs_f64() * 1000.0;
		let cpu = perf::thread_cpu_ms() - std::mem::take(&mut self.input_cpu);
		let mut sample =
			perf::Sample { input: std::mem::take(&mut self.input_ms), ..perf::Sample::default() };
		let start = Instant::now();
		self.now = ((time.target - self.start) * 1000.0).max(self.now);
		// The tick reads the frame's document time (and asks for its wake-ups
		// from there).
		let now = self.doc_now();
		self.doc.ui().set_time(now);
		// Out of sight, animations ask for no frames (the app's timers still
		// do) and nothing paints: the surface would refuse the frame; the
		// first one back in view paints afresh.
		let visible = on_screen(host);
		self.doc.ui().set_occluded(!visible);
		// The server lost what the window showed (X11 expose, shown again):
		// the last frame draws again even when nothing changed.
		#[cfg(target_os = "linux")]
		if host.take_exposed() {
			self.stale = true;
		}
		let span = tracing::trace_span!("tick").entered();
		let ticking = self.doc.tick(self.now);
		drop(span);
		sample.tick = ms(start);
		let start = Instant::now();
		let span = tracing::trace_span!("update").entered();
		let more = self.update_doc(now) || ticking;
		// The agent's requests and overlay apply before this frame paints.
		#[cfg(not(target_arch = "wasm32"))]
		let more = (self.serve_devtools(host) && self.update_doc(now)) || more;
		self.spelling.pump(self.doc.ui());
		drop(span);
		sample.update = ms(start);
		sample.flushed(std::mem::take(&mut self.doc.ui().flush_times));
		let clear = clear_color(self.doc.background(), self.transparent);
		#[cfg(target_os = "linux")]
		let clear = self.round_corners(host, clear);
		let options = self.doc.render_options();
		// Around the view (status bar, home indicator) shows the page's color.
		#[cfg(any(target_os = "ios", target_os = "android"))]
		host.set_background(clear);
		if !self.lost && self.gpu.lost() {
			self.lost = true;
			let reason = self.gpu.lost_reason();
			tracing::error!(
				gpu = %self.gpu.info,
				reason = reason.as_deref().unwrap_or("not given"),
				"the gpu device is lost; the window stops drawing"
			);
			self.doc.gpu_lost(&self.gpu.info, reason.as_deref());
		}
		let lost = self.lost;
		// Whether this frame paints and renders: when nothing changed, the
		// surface keeps showing the last frame.
		let mut drawn = false;
		// What it drew: whether web view geometry goes out with it, and
		// whether it waits for a drawable.
		let mut staged = None;
		let scope = self.setup_scope();
		if !visible {
			self.stale = true;
		} else if let Some(surface) = self.surface.as_mut().filter(|_| !lost) {
			surface.set_options(&self.gpu, &options);
			self.renderer.set_options(&self.gpu, &options);
			let look = Some((options, clear));
			let ui = self.doc.ui();
			let stale = std::mem::take(&mut self.stale) || self.look != look || ui.needs_paint();
			self.look = look;
			let scale = ui.scale;
			if stale {
				let start = Instant::now();
				let _paint = tracing::trace_span!("paint").entered();
				ui.scene(&self.gpu, &mut self.renderer);
				sample.paint = ms(start);
				sample.painted(std::mem::take(&mut ui.paint_counts));
			}
			// Web view geometry goes out with this frame as it presents.
			let web = self.webviews.stage(ui, webviews::Caps::of(host), now);
			// Moved web views present with a frame (the last one again when
			// the document is unchanged), in the transaction they commit in.
			drawn = stale || web;
			if drawn {
				let (scene, mut glyphs) = self.doc.ui().painted();
				let span = tracing::trace_span!("render").entered();
				let ready = self
					.renderer
					.draw(&self.gpu, surface, scene, &mut glyphs, scale, clear);
				drop(span);
				staged = Some((web, full && ready));
			}
			// Hidden panes' canvases age by wall time: wake to drop them
			// even when nothing draws.
			if let Some(due) = self.renderer.trim_fragments() {
				host.request_frame_after(due.as_secs_f64());
			}
		}
		// A frame that waits for a drawable presents later; the rest now.
		let hold = match staged {
			Some((web, true)) => Some(web),
			Some((web, false)) => {
				self.present(host, web, now);
				sample.web = web;
				sample.gfx = self.renderer.frame_timings();
				None
			},
			None => None,
		};
		if !self.setup_ok(host, scope) {
			return;
		}
		// Command buffers that hung since the last frame (the GPU was
		// reset): the app may move off the device.
		if drawn {
			let hangs = self.gpu.hangs();
			if hangs > self.hangs {
				self.hangs = hangs;
				self.doc.gpu_hung(&self.gpu.info, hangs);
			}
		}
		sample.thread = perf::thread_cpu_ms() - cpu;
		sample.why = perf::Why::of(self.doc.ui(), ticking, more);
		self.sync(host);
		if host.accessibility_active() {
			let full = std::mem::take(&mut self.a11y_full);
			let title = Some(self.title.as_str());
			let ui = self.doc.ui();
			// Changes away from the focus coalesce: the platform pays per
			// updated node, and streaming content changes every frame.
			let send = full
				|| match ui.accessibility_pending(title) {
					a11y::Pending::None => false,
					a11y::Pending::Urgent => true,
					a11y::Pending::Deferrable => {
						let wait = self.a11y_sent + a11y::DEFER_MS - self.now;
						if wait > 0.0 {
							host.request_frame_after(wait / 1000.0);
						}
						wait <= 0.0
					},
				};
			if send {
				let _a11y = tracing::trace_span!("accessibility", full).entered();
				self.a11y_sent = self.now;
				if let Some(update) = ui.accessibility_update(title, full) {
					host.update_accessibility(update);
				}
			}
		}
		// Out of sight, only the app's own tick keeps frames coming at once.
		let next = (more && visible) || ticking || self.scrolls.pending();
		if let Some(web) = hold {
			self.perf.deferred();
			#[cfg(any(target_os = "macos", target_os = "ios"))]
			host.request_frame_when_presentable();
			self.held = Some(Held { sample, at: time.now, more, next, web, now });
		} else if drawn {
			self.record(sample, time.now, more);
			// The launch is interactive at the run loop's next turn.
			#[cfg(not(target_arch = "wasm32"))]
			if self.perf.frames() == 1 {
				host.proxy().wake();
			}
		} else {
			self.perf.idle(more, Some(time.now));
		}
		if next {
			host.request_frame();
		} else if let Some(due) = self.doc.ui().next_timer_due()
			&& let Some(ms) = self.timeline.app_ms(due - self.doc_now())
		{
			host.request_frame_after((ms / 1000.0).max(0.0));
		}
		#[cfg(not(target_arch = "wasm32"))]
		self.pump(host);
		self.deliver_queued(host);
	}

	fn event(&mut self, host: &mut Host, event: Event) -> bool {
		if matches!(self.setup, Setup::Refused) {
			return false;
		}
		self.perf.turn();
		self.perf.event();
		// Host hover moves wait for the next frame (the latest one wins).
		// Moves with a button down apply at once: a drag out of the window
		// begins from the event being dispatched (macOS). Injected ones too,
		// as the control channel's next command expects.
		if matches!(event, Event::PointerMove { pressed: false, .. }) && !self.injecting {
			self.pending_move = Some((event, host.event_time()));
			host.request_frame();
			return true;
		}
		self.flush_move(host);
		// Host precise scrolls go out with the frames that show them; browsers
		// already pace wheel events and scroll the page by what the app leaves.
		if !cfg!(target_arch = "wasm32")
			&& !self.injecting
			&& let Some(report) = host.event_time().and_then(|time| Report::of(&event, time))
		{
			self.scrolls.push(report, host.now());
			host.request_frame();
			return true;
		}
		// Nothing overtakes them.
		self.scrolls.flush();
		self.send_scrolls(host);
		let handled = self.timed(host, event, host.event_time());
		self.sync(host);
		self.deliver_queued(host);
		host.request_frame();
		handled
	}

	fn wake(&mut self, host: &mut Host) {
		if matches!(self.setup, Setup::Refused) {
			return;
		}
		let _wake = tracing::trace_span!("wake").entered();
		self.perf.turn();
		self.perf.woke();
		self.catch_up(host);
		self.tell_refused();
		self.doc.refresh();
		#[cfg(not(target_arch = "wasm32"))]
		self.serve_devtools(host);
		self.spelling.pump(self.doc.ui());
		#[cfg(not(target_arch = "wasm32"))]
		self.pump(host);
		self.sync(host);
		self.deliver_queued(host);
		host.request_frame();
	}
}
