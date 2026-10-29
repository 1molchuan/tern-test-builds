//! Offscreen session: an [`App`] and its companion documents on a GPU
//! without a window, driven by scenario and control commands on a virtual
//! clock.
//!
//! Time only moves on `wait`, settles and the harness's implicit waits (page
//! load plus 900 ms after boot, 300 ms after a mid-scenario `size`, 12 ms per
//! typed key), in 120 Hz frames that each tick the app and update every
//! document, like a real display. Background work (worker threads waking the
//! app) is applied between frames; commands that wait for it
//! ([`Settle::Until`]) let virtual time follow the wall clock meanwhile.
//! Input commands synthesize the events Playwright sends; gestures (`pinch`,
//! `rotate`, `smart-magnify`, `swipe`, `force-click`, `touch`) send the
//! platform events a host would, through the window driver's translation,
//! their steps one frame apart on the virtual clock. `shot` renders the
//! target document to a PNG plus a layout dump; `record` films it
//! ([`crate::record`]), time stepping onto each of its frames.
//!
//! Native menus ([`Menus`]) are not drawn (shots never show them): after
//! every command and frame, a document's context-menu requests open (or
//! close) its headless context menu, which `menu <id>` chooses from and
//! `menu-close` or the next input command dismisses, like a real modal
//! menu; `menu <id>` reaches the menu bar, Dock and tray menus too. `a11y`
//! actions go to the document as a window's assistive-technology requests do.
//! The session keeps its own primary selection, as Linux hosts do: a
//! document's selected text replaces it, and a paste request (a code view's
//! middle click, `click X Y middle`) pastes it at the focused caret.
//!
//! A document's [`System`](crate::System) requests are recorded, not
//! performed (`system` shows them): every call succeeds, clipboard writes
//! fill the headless clipboard, and dialogs stay pending until the scenario's
//! `dialog` command answers them. `notification-click`, `global-shortcut`,
//! `global-input`, `open-files`, `open-url`, `second-instance` and `power`
//! deliver the system events a window would get, `share-finish` closes the
//! share UI the document showed, and `permission` sets every document's
//! permission answer. Registration calls and the login item only flip the
//! recorded state (registration results arrive like a window's), sounds are
//! only logged, and the app's
//! [`Secrets`](crate::Secrets) are a fresh in-memory store per boot
//! (`system` lists its account names under `secrets`). Like a window, a
//! session splits `--open-url` / `--open-file` out of its arguments and
//! delivers them as `OpenUrl` / `OpenFiles` when each scenario opens.
//!
//! With frame timing on ([`Session::set_perf`]), every frame the window would
//! draw is also painted and rendered offscreen exactly like a window frame,
//! and its phases are recorded ([`crate::perf`]).
//!
//! `devtools` opens the devtools ([`stencil_devtools`]) on the main document
//! as the companion `devtools`: the session serves their agent after every
//! frame's update of the main document and lets it see input to the main
//! document first (picking swallows what it takes). Their clock runs,
//! pauses and seeks the main document's timeline alone, and their media
//! emulation overrides the settings `appearance`, `reduce-motion`, … and
//! `window-focus` give the main document until released, when the latest
//! of those apply again.

use std::{
	fs,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_devtools::{Clock, Inspector, Media, Target};
use stencil_kit::TooltipLayer;
use stencil_platform as platform;
use stencil_thread::Wake;
use stencil_ui::{
	Document, EventKind, HasUi, InputEvent, Modifiers, NodeId, Pointer, PointerButton, Ui,
	a11y::accesskit::ActionRequest,
	gfx::{self, Gpu, Renderer},
};

use crate::{
	App, ClipboardData, CommandError, MAIN, Menus, Mode, Pane, Settle, SystemEvent, WebCalls,
	WebReport,
	control::{self, Control, PerfCmd},
	devtools, dump,
	menus::{no_menus_json, swallowed_release},
	pane::{Caret, capture, release_images},
	perf::{self, Perf},
	record::Recording,
	scenario::{
		self, ClickButton, ClickTarget, Command, Op, Record, ScenarioError, Step, World as _,
	},
	secrets::Secrets,
	synth::{self, Script},
	system::{self, no_system_json},
	window::{SystemMedia, Timeline},
};

/// One display frame at 120 Hz, in ms.
pub const FRAME_MS: f64 = 1000.0 / 120.0;
/// From the page's boot-time CSS animations starting (the document is built
/// ~30 ms into navigation) to `document.fonts.ready` resolving in the
/// harness's `openPage`, measured in headless Chromium: 140–170 ms.
const LOAD_MS: f64 = 150.0;
/// The harness lets the page settle this long after fonts are ready before
/// the first command (`openPage` in `tools/ref/capture.ts`).
const BOOT_MS: f64 = 900.0;
/// The harness's settle after a mid-scenario viewport change.
pub const RESIZE_MS: f64 = 300.0;
/// Playwright `keyboard.type` delay per key in the harness.
pub const TYPE_DELAY_MS: f64 = 12.0;
/// Playwright `mouse.move` steps in the harness.
pub const MOVE_STEPS: u32 = 4;

/// Viewport size in CSS px and device scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
	/// Width in CSS px.
	pub width:  f32,
	/// Height in CSS px.
	pub height: f32,
	/// Device px per CSS px.
	pub scale:  f32,
}

impl Viewport {
	/// `options`' content size at `scale`.
	pub const fn of(options: &platform::WindowOptions, scale: f32) -> Self {
		Self { width: options.size.width as f32, height: options.size.height as f32, scale }
	}
}

/// Wall time of the last frame's phases, in ms.
#[derive(Clone, Copy, Debug, Default)]
struct Timings {
	/// Document update.
	update: f64,
	/// Render + readback of the last shot.
	render: f64,
}

/// Milliseconds since `start`.
fn ms_since(start: Instant) -> f64 {
	start.elapsed().as_secs_f64() * 1000.0
}

/// Per-document driver state.
struct Slot {
	/// `target` name.
	name:        &'static str,
	/// Its window's title: the accessibility tree's root name.
	title:       String,
	/// Offscreen renderer (pipelines, atlases and caches stay warm across
	/// scenarios; glyph keys are per document, so one per document).
	renderer:    Renderer,
	/// Current viewport.
	viewport:    Viewport,
	/// Rendered without a white backdrop, keeping the alpha (vibrancy and
	/// bare windows, [`platform::WindowOptions::translucent`]).
	transparent: bool,
	/// Pointer position in viewport CSS px.
	pointer:     [f32; 2],
	/// Fingers the scenario holds on its touch screen.
	touches:     synth::Touches,
	/// The document's tooltip overlay.
	tooltip:     TooltipLayer,
}

/// A headless app instance with its GPU, renderers and virtual clocks.
pub struct Session<A: App> {
	/// GPU device.
	gpu:        Gpu,
	/// Arguments the app boots from (without the launch's open requests).
	args:       Vec<String>,
	/// The launch's open requests, delivered when a scenario opens.
	opens:      Vec<SystemEvent>,
	/// The app's secure storage since its last boot.
	secrets:    Secrets,
	/// The app (the main document).
	app:        A,
	/// Its companion documents.
	companions: Vec<Box<dyn Pane>>,
	/// The agent of the devtools open on the main document (their document
	/// is the companion named [`devtools::NAME`]).
	devtools:   Option<Inspector>,
	/// Driver state per document, main first.
	slots:      Vec<Slot>,
	/// Index of the document input commands go to.
	target:     usize,
	/// Wakes from worker threads.
	wakes:      flume::Receiver<()>,
	/// The sender behind [`Session::wakes`].
	wake:       flume::Sender<()>,
	/// The system's appearance and accessibility settings (`appearance`,
	/// `reduce-motion`, …, `window-focus` of the main document).
	media:      SystemMedia,
	/// What the main document was last told of them.
	applied:    Option<SystemMedia>,
	/// The devtools' overrides of [`Session::media`] for the main document.
	emulated:   Media,
	/// Scenario name (layout dump header).
	scenario:   String,
	/// Where shots go.
	out_dir:    PathBuf,
	/// Appended to shot names (`-dark`).
	suffix:     &'static str,
	/// Virtual app time in ms.
	now:        f64,
	/// Document timeline time in ms (stops while frozen).
	doc_now:    f64,
	/// `freeze-anims` is in effect.
	frozen:     bool,
	/// The main document's timeline over [`Session::doc_now`]: the
	/// devtools' playback rate and pause.
	main_clock: Timeline,
	/// What the app copied, every flavor (the headless clipboard), or what
	/// the scenario's `clipboard` command put there.
	clipboard:  ClipboardData,
	/// The primary selection a document set (the headless one), which a
	/// middle click pastes.
	primary:    Option<String>,
	/// Frames run since the documents were created.
	frames:     u64,
	/// Phase timings of the last frame / shot.
	timings:    Timings,
	/// Offscreen frame timing, when on.
	perf:       Option<Perf>,
	/// The window would draw the next frame: input, a command or a resize
	/// since the last frame, or the last frame animated.
	wants:      bool,
	/// Input handling time (ms) since the last drawn frame.
	input_ms:   f64,
	/// Thread CPU time (ms) of that input handling.
	input_cpu:  f64,
	/// `serve` between commands: when the documents were last brought up
	/// to date ([`Session::idle`]).
	idle_at:    Option<Instant>,
	/// The last idle frame animated.
	idle_more:  bool,
	/// The video `record` is filming.
	recording:  Option<Recording>,
}

/// Why a scenario run failed.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
	/// The scenario file could not be read.
	#[error("cannot read {}: {source}", path.display())]
	Read {
		/// The file.
		path:   PathBuf,
		/// The I/O error.
		source: std::io::Error,
	},
	/// The scenario does not parse.
	#[error(transparent)]
	Parse(#[from] ScenarioError),
	/// A step failed.
	#[error("{file}:{line}: `{src}` failed: {message}")]
	Step {
		/// The scenario file.
		file:    String,
		/// 1-based line.
		line:    usize,
		/// The step's source text.
		src:     String,
		/// What went wrong.
		message: String,
	},
}

/// Overrides for a scenario's viewport (`shot --size WxH@S`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SizeOverride {
	/// Forces the initial viewport size in CSS px, replacing leading `size`
	/// commands.
	pub size:  Option<[f32; 2]>,
	/// Default device scale (a `size W H S` command still overrides it).
	pub scale: Option<f32>,
}

/// Why a command failed: a message, an app command the app does not
/// implement (scenario files skip those), or the end of what applies
/// (scenario files stop there).
#[derive(Debug)]
pub enum ExecError {
	/// Not implemented by the app.
	Unsupported(&'static str),
	/// Failed.
	Failed(String),
	/// [`CommandError::Stop`].
	Stop(String),
}

impl From<String> for ExecError {
	fn from(message: String) -> Self {
		Self::Failed(message)
	}
}

impl From<CommandError> for ExecError {
	fn from(err: CommandError) -> Self {
		match err {
			CommandError::Unsupported(what) => Self::Unsupported(what),
			CommandError::Failed(message) => Self::Failed(message),
			CommandError::Stop(reason) => Self::Stop(reason),
		}
	}
}

impl std::fmt::Display for ExecError {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Unsupported(what) => write!(f, "`{what}` is not supported"),
			Self::Failed(message) => f.write_str(message),
			Self::Stop(reason) => write!(f, "stopped: {reason}"),
		}
	}
}

impl<A: App> Session<A> {
	/// Opens the GPU and boots the app from `args` (not laid out yet; call
	/// [`Session::open`] before running commands).
	///
	/// # Errors
	/// No GPU, or the app does not boot.
	pub fn new(args: Vec<String>) -> Result<Self, String> {
		let gpu = Gpu::new().map_err(|e| e.to_string())?;
		let launch = platform::split_launch(args);
		let cwd = std::env::current_dir().unwrap_or_default();
		let opens = system::opens(launch.urls, launch.files, &cwd);
		let args = launch.args;
		let secrets = crate::secrets::headless();
		let app = A::boot(&args, Mode::Headless)?;
		let (wake, wakes) = flume::bounded(1);
		let window = A::window();
		let viewport = Viewport::of(&window, 2.0);
		let slot = Slot {
			name: MAIN,
			transparent: window.translucent(),
			title: window.title,
			renderer: Renderer::new(&gpu),
			viewport,
			pointer: [viewport.width / 2.0, viewport.height / 2.0],
			touches: synth::Touches::default(),
			tooltip: TooltipLayer::default(),
		};
		let mut session = Self {
			gpu,
			args,
			opens,
			secrets,
			app,
			companions: Vec::new(),
			devtools: None,
			slots: vec![slot],
			target: 0,
			wakes,
			wake,
			media: SystemMedia::default(),
			applied: None,
			emulated: Media::default(),
			scenario: String::new(),
			out_dir: PathBuf::new(),
			suffix: "",
			now: 0.0,
			doc_now: 0.0,
			frozen: false,
			main_clock: Timeline::default(),
			clipboard: ClipboardData::default(),
			primary: None,
			frames: 0,
			timings: Timings::default(),
			perf: None,
			wants: true,
			idle_at: None,
			idle_more: false,
			input_ms: 0.0,
			input_cpu: 0.0,
			recording: None,
		};
		session.attach();
		Ok(session)
	}

	/// Wires the documents to the wake channel and adopts the app's
	/// companions (keeping renderers of documents that already had one).
	fn attach(&mut self) {
		let wake = Wake::Channel(self.wake.clone());
		Pane::gpu(&mut self.app, &self.gpu.info);
		Pane::waker(&mut self.app, wake.clone());
		self.companions.clear();
		self.slots.truncate(1);
		// The devtools inspected the old document.
		self.devtools = None;
		// A rebooted app has a new document.
		self.slots[0].tooltip = TooltipLayer::default();
		for c in self.app.companions() {
			let mut doc = c.doc;
			doc.gpu(&self.gpu.info);
			doc.waker(wake.clone());
			let viewport = Viewport::of(&c.options, self.slots[0].viewport.scale);
			self.slots.push(Slot {
				name: c.name,
				transparent: c.options.translucent(),
				title: c.options.title,
				renderer: Renderer::new(&self.gpu),
				viewport,
				pointer: [viewport.width / 2.0, viewport.height / 2.0],
				touches: synth::Touches::default(),
				tooltip: TooltipLayer::default(),
			});
			self.companions.push(doc);
		}
		// Every word is spelled right until a `spelling` command says not.
		for i in 0..self.slots.len() {
			crate::spelling::command(self.pane(i).doc(), Some(&[]));
		}
	}

	/// [`Pane::update`] of document `i` to `now`, its spell checks (against
	/// the deterministic dictionary, synchronously), then its tooltip
	/// overlay. A requested screen transition or screenshot captures its
	/// frame here, as the window's next paint would (headless frames do not
	/// paint otherwise), and so do requested fragment recordings unless
	/// `drawn`: a timed frame drawing the document right after records them
	/// there, as the window does. Returns whether another frame is needed.
	fn update_pane(&mut self, i: usize, now: f64, drawn: bool) -> bool {
		let (pane, slot, gpu) = self.parts(i);
		let more = pane.update(now);
		let doc = pane.doc();
		if doc.capture_pending() || (!drawn && doc.fragment_record_pending()) {
			doc.scene(gpu, &mut slot.renderer);
		}
		pane.doc().check_spelling_now();
		slot.tooltip.sync(pane.doc()) || more
	}

	/// Document `i` (0: the app).
	fn pane(&mut self, i: usize) -> &mut dyn Pane {
		if i == 0 {
			&mut self.app
		} else {
			&mut *self.companions[i - 1]
		}
	}

	/// Every document (the app's, then its companions') with its `target`
	/// name, for inspection between commands.
	pub(crate) fn documents(&mut self) -> Vec<(&'static str, &mut stencil_ui::Document)> {
		let docs = std::iter::once(Pane::doc(&mut self.app))
			.chain(self.companions.iter_mut().map(|c| c.doc()));
		self.slots.iter().map(|s| s.name).zip(docs).collect()
	}

	/// Document `i`, its driver state and the GPU, borrowed side by side.
	fn parts(&mut self, i: usize) -> (&mut dyn Pane, &mut Slot, &Gpu) {
		let pane: &mut dyn Pane = if i == 0 {
			&mut self.app
		} else {
			&mut *self.companions[i - 1]
		};
		(pane, &mut self.slots[i], &self.gpu)
	}

	/// The document input commands go to.
	fn target(&mut self) -> &mut dyn Pane {
		self.pane(self.target)
	}

	/// The app.
	pub const fn app(&mut self) -> &mut A {
		&mut self.app
	}

	/// Turns offscreen frame timing on (fresh collection, GPU timestamps when
	/// the device has them) or off. Reports print every `STENCIL_PERF`
	/// frames.
	pub fn set_perf(&mut self, on: bool) {
		self.slots[0].renderer.set_gpu_timing(&self.gpu, on);
		self.perf = on.then(Perf::from_env);
		self.app.doc().flush_times = stencil_ui::FlushTimes::default();
		self.app.doc().work_trace = self
			.perf
			.as_ref()
			.filter(|p| p.traces_nodes())
			.map(|_| stencil_ui::WorkTrace::default());
		self.wants = true;
	}

	/// Starts scenario `name` with fresh documents at `viewport` (the harness
	/// opens a new page per scenario) in the `dark` appearance, writing shots
	/// named `<shot><suffix>` to `out_dir`, and lets it settle for the boot
	/// time.
	///
	/// # Errors
	/// The app does not boot again.
	pub fn open(
		&mut self,
		name: &str,
		out_dir: PathBuf,
		viewport: Viewport,
		dark: bool,
		suffix: &'static str,
	) -> Result<(), String> {
		// A recording the last scenario left running ends with it.
		self.recording = None;
		if self.frames > 0 {
			for i in 0..self.slots.len() {
				let (pane, slot, _) = self.parts(i);
				release_images(pane.doc(), &mut slot.renderer);
				// The new document's font system and node ids reuse glyph and
				// layer cache keys the old one minted.
				slot.renderer.reset_caches();
			}
			self.secrets = crate::secrets::headless();
			self.app = A::boot(&self.args, Mode::Headless)?;
			self.attach();
		}
		name.clone_into(&mut self.scenario);
		self.out_dir = out_dir;
		self.suffix = suffix;
		self.now = 0.0;
		self.doc_now = 0.0;
		self.frozen = false;
		self.main_clock = Timeline::default();
		self.clipboard = ClipboardData::default();
		self.primary = None;
		self.frames = 0;
		self.target = 0;
		self.media = SystemMedia { dark, ..SystemMedia::default() };
		self.emulated = Media::default();
		self.applied = None;
		self.push_media();
		let scale = viewport.scale;
		self.set_viewport(0, viewport);
		for i in 0..self.slots.len() {
			let v = self.slots[i].viewport;
			self.set_viewport(i, Viewport { scale, ..v });
			self.slots[i].pointer = [v.width / 2.0, v.height / 2.0];
			self.slots[i].touches = synth::Touches::default();
			if i > 0 {
				self.pane(i).appearance(dark);
			}
		}
		for open in self.opens.clone() {
			self.system_event(0, &open);
		}
		self.advance(LOAD_MS + BOOT_MS);
		Ok(())
	}

	/// Applies a viewport to document `i`.
	fn set_viewport(&mut self, i: usize, viewport: Viewport) {
		self.slots[i].viewport = viewport;
		self.wants = true;
		self
			.pane(i)
			.doc()
			.set_viewport(viewport.width, viewport.height, viewport.scale);
	}

	/// Runs one scenario command. Output commands return a JSON result.
	///
	/// # Errors
	/// The command failed or is unsupported.
	pub fn exec(&mut self, cmd: &Command<A::World>) -> Result<Option<Value>, ExecError> {
		let result = match cmd {
			Command::Op(op) => self.op(op).map_err(ExecError::Failed),
			Command::World(world) => self.world(world).map(|()| None),
		};
		// A recording that failed during the command fails it.
		if self.recording.as_ref().is_some_and(Recording::failed)
			&& let Some(Err(message)) = self.stop_recording()
		{
			return Err(ExecError::Failed(message));
		}
		result
	}

	/// Runs one harness command.
	fn op(&mut self, op: &Op) -> Result<Option<Value>, String> {
		if op.is_input() {
			self.dismiss_popup();
		}
		match op {
			Op::Size { w, h, scale } => {
				let scale = scale.unwrap_or(self.slots[self.target].viewport.scale);
				self.set_viewport(self.target, Viewport { width: *w, height: *h, scale });
				self.advance(RESIZE_MS);
			},
			Op::Wait(ms) => {
				self.advance(*ms);
			},
			Op::Move { x, y } => self.move_to([*x, *y], MOVE_STEPS, Modifiers::default()),
			Op::Down(at) | Op::Up(at) => {
				if let Some(at) = at {
					self.move_to(*at, 1, Modifiers::default());
				}
				let [x, y] = self.slots[self.target].pointer;
				let (button, pointer, mods) =
					(PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
				self.input(if matches!(op, Op::Down(_)) {
					InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods }
				} else {
					InputEvent::PointerUp { x, y, button, pointer, mods }
				});
				self.frame();
			},
			Op::Click { target, clicks, opts } => {
				let at = match target {
					ClickTarget::At(at) => *at,
					ClickTarget::Selector(selector) => dump::center_of(self.target().doc(), selector)?,
				};
				let mods = crate::modifiers(opts.mods);
				self.move_to(at, 1, mods);
				let [x, y] = at;
				let button = match opts.button {
					ClickButton::Left => PointerButton::Primary,
					ClickButton::Right => PointerButton::Secondary,
					ClickButton::Middle => PointerButton::Auxiliary,
				};
				let pointer = Pointer::MOUSE;
				for n in 1..=*clicks {
					self.input(InputEvent::PointerDown { x, y, button, clicks: n, pointer, mods });
					self.input(InputEvent::PointerUp { x, y, button, pointer, mods });
				}
				self.frame();
			},
			Op::Hover(selector) => {
				let at = dump::center_of(self.target().doc(), selector)?;
				self.move_to(at, 1, Modifiers::default());
			},
			Op::Wheel { dx, dy, opts } => {
				let [x, y] = self.slots[self.target].pointer;
				let mods = crate::modifiers(opts.mods);
				self.input(InputEvent::PointerMove { x, y, pointer: Pointer::MOUSE, mods });
				self.input(InputEvent::Wheel {
					x,
					y,
					dx: *dx,
					dy: *dy,
					precise: !opts.lines,
					phase: crate::scroll_phase(opts.phase),
					momentum: crate::scroll_phase(opts.momentum),
					mods,
				});
				self.frame();
			},
			Op::Pinch { at, scale, steps } => {
				let pos = self.move_to_point(*at);
				self.play(synth::pinch(pos, f64::from(*scale), *steps));
			},
			Op::Rotate { at, degrees, steps } => {
				let pos = self.move_to_point(*at);
				self.play(synth::rotate(pos, f64::from(*degrees), *steps));
			},
			Op::SmartMagnify(at) => {
				let pos = self.move_to_point(*at);
				self.play(vec![(0, platform::Event::SmartMagnify { pos })]);
			},
			Op::Swipe { direction, at, discrete } => {
				let at = at.unwrap_or(self.slots[self.target].pointer);
				let pos = self.move_to_point(at);
				let width = f64::from(self.slots[self.target].viewport.width);
				self.play(if *discrete {
					vec![(0, platform::Event::Swipe { pos, direction: *direction })]
				} else {
					synth::swipe(pos, *direction, width)
				});
			},
			Op::FingerSwipe { direction, at, to, hold } => {
				let at = at.unwrap_or(self.slots[self.target].pointer);
				let pos = self.move_to_point(at);
				self.play(synth::finger_swipe(pos, *direction, *to, *hold));
			},
			Op::ForceClick(target) => {
				let at = match target {
					ClickTarget::At(at) => *at,
					ClickTarget::Selector(selector) => dump::center_of(self.target().doc(), selector)?,
				};
				let pos = self.move_to_point(at);
				self.play(synth::force_click(pos));
			},
			Op::Touch { id, action } => {
				let script = self.slots[self.target].touches.run(*id, *action)?;
				self.play(script);
			},
			Op::Key(combo) => {
				let (key, mods) = synth::combo(combo)?;
				self.press(key, mods, None, None);
				self.frame();
			},
			Op::KeyDown(combo) | Op::KeyUp(combo) => {
				self.platform(synth::key_event(combo, matches!(op, Op::KeyDown(_)))?);
				self.frame();
			},
			Op::Type(text) => {
				for ch in text.chars() {
					let (key, mods) = synth::typed_key(ch);
					self.press(key, mods, Some(ch), None);
				}
				self.frame();
			},
			Op::Preedit(text) => {
				let end = text.len();
				self.platform(platform::Event::Preedit {
					text:   text.clone(),
					cursor: Some((end, end)),
				});
				self.frame();
			},
			Op::Commit { text, key: None } => {
				self.platform(platform::Event::Text(text.clone()));
				self.frame();
			},
			Op::Commit { text, key: Some(combo) } => {
				let (key, mods) = synth::combo(combo)?;
				self.press(key, mods, None, Some(text));
				self.frame();
			},
			Op::WindowFocus(on) => {
				if self.target == 0 {
					self.media.focused = *on;
				}
				// The devtools hold the main document's focus where they set it.
				if self.target != 0 || self.emulated.focused.is_none() {
					self.platform(platform::Event::WindowFocus(*on));
				}
				self.frame();
			},
			Op::Appearance(dark) => {
				self.media.dark = *dark;
				for i in 1..self.slots.len() {
					self.pane(i).appearance(*dark);
				}
				self.push_media();
			},
			Op::ReduceMotion(on) => {
				self.media.reduce_motion = *on;
				for i in 1..self.slots.len() {
					self.pane(i).reduce_motion(*on);
				}
				self.push_media();
			},
			Op::ReduceTransparency(on) => {
				self.media.reduce_transparency = *on;
				for i in 1..self.slots.len() {
					self.pane(i).reduce_transparency(*on);
				}
				self.push_media();
			},
			Op::IncreaseContrast(on) => {
				self.media.increase_contrast = *on;
				for i in 1..self.slots.len() {
					self.pane(i).increase_contrast(*on);
				}
				self.push_media();
			},
			Op::DifferentiateWithoutColor(on) => {
				self.media.differentiate_without_color = *on;
				for i in 1..self.slots.len() {
					self.pane(i).differentiate_without_color(*on);
				}
				self.push_media();
			},
			Op::FreezeAnims => self.frozen = true,
			Op::Thaw => self.thaw(),
			Op::MotionAt(ms) => {
				self.frozen = true;
				self.poll_wakes();
				for i in 0..self.slots.len() {
					self.pane(i).doc().seek_animations(*ms);
				}
				self.wants = true;
				self.frame();
			},
			Op::Devtools(true) => self.open_devtools(),
			Op::Devtools(false) => self.close_devtools(),
			Op::Shot(name) => return self.shot(name).map(Some),
			Op::Record(cmd) => return self.record(cmd),
			Op::Target(name) => {
				self.target = self
					.slots
					.iter()
					.position(|s| s.name == name)
					.ok_or_else(|| format!("no document `{name}` (have {})", self.names()))?;
			},
			Op::Menu(id) => {
				tracing::debug!(%id, "menu action");
				let pane = self.target();
				match pane.menus().and_then(|menus| menus.find(id)) {
					Some(true) => {
						if let Some(menus) = pane.menus() {
							menus.forget_popup();
						}
						pane.menu_action(id);
						popup_closed(pane);
					},
					Some(false) => {
						self.dismiss_popup();
						self.target().menu_action(id);
					},
					None => return Err(format!("no enabled menu item `{id}`")),
				}
				self.wants = true;
				self.frame();
			},
			Op::MenuClose => {
				if !self.dismiss_popup() {
					return Err("menu-close: no open context menu".to_owned());
				}
			},
			Op::A11y { action, selector, data } => {
				let request = dump::a11y_request(self.target().doc(), selector, *action, data)?;
				let performed = self.a11y(&request);
				self.frame();
				if !performed {
					return Err(format!("{op}: not performed (not exposed, or no such action)"));
				}
			},
			Op::Drop { target, data, op, hold } => {
				return self.drop_at(target, data, *op, *hold).map(Some);
			},
			Op::DragEnd(op) => {
				if self.target().doc().input.drag_out().is_none() {
					return Err("drag-end: no drag out of the window in progress".to_owned());
				}
				// The release the system's drag loop swallowed, as the hosts
				// deliver it.
				let pane = self.target();
				if let Some(release) = swallowed_release(pane.doc()) {
					pane.input(release);
				}
				self.platform(platform::Event::DragEnded(*op));
				self.frame();
			},
			Op::WebView { selector, event } => {
				let pane = self.target();
				let node = dump::web_target(pane.doc(), selector)?;
				pane.web_event(node, event.clone());
				self.wants = true;
				self.frame();
			},
			Op::HapticReply { id, result } => {
				let event = self
					.target()
					.system()
					.ok_or_else(|| String::from("haptic-reply: no pending haptic"))?
					.answer_haptic(*id, result.clone())?;
				self.system_event(self.target, &event);
			},
			Op::Dialog { id, answer } => {
				let (id, result) = self
					.target()
					.system()
					.ok_or_else(|| "dialog: no pending dialog".to_owned())
					.and_then(|system| system.answer(*id, answer))?;
				self.system_event(self.target, &SystemEvent::Dialog { id, result });
				return Ok(Some(json!({ "id": id.0 })));
			},
			Op::NotificationClick { id, action } => {
				let event = match self.target().system() {
					Some(system) => system.clicked(id, action.as_deref())?,
					None => return Err(format!("notification-click: no notification `{id}`")),
				};
				self.system_event(self.target, &event);
			},
			Op::GlobalShortcut(accelerator) => {
				if !self
					.target()
					.system()
					.is_some_and(|system| system.registered(*accelerator))
				{
					return Err(format!("global-shortcut: `{accelerator}` is not registered"));
				}
				self.system_event(self.target, &SystemEvent::GlobalShortcut(*accelerator));
			},
			Op::GlobalInput(input) => {
				let monitoring: Vec<usize> = (0..self.slots.len())
					.filter(|&i| {
						self
							.pane(i)
							.system()
							.is_some_and(|system| system.input_monitor())
					})
					.collect();
				if monitoring.is_empty() {
					return Err("global-input: no document has the input monitor on".to_owned());
				}
				for i in monitoring {
					self.system_event(i, &SystemEvent::GlobalInput(*input));
				}
			},
			// Permissions are the process's: every document's answer changes.
			Op::Permission { permission, granted } => {
				for i in 0..self.slots.len() {
					if let Some(system) = self.pane(i).system() {
						system.answer_permission(*permission, *granted);
					}
				}
				self.wants = true;
				self.frame();
			},
			Op::OpenFiles(paths) => {
				self.system_event(self.target, &SystemEvent::OpenFiles(paths.clone()));
			},
			Op::OpenUrl(url) => self.system_event(self.target, &SystemEvent::OpenUrl(url.clone())),
			Op::SecondInstance(args) => {
				let cwd = std::env::current_dir().unwrap_or_default();
				for event in system::second_instance(args.clone(), cwd) {
					self.system_event(self.target, &event);
				}
			},
			Op::ShareFinish(service) => {
				if !self
					.target()
					.system()
					.is_some_and(|system| system.sharing())
				{
					return Err("share-finish: no share UI is shown".to_owned());
				}
				self.system_event(self.target, &SystemEvent::ShareFinished(service.clone()));
			},
			Op::Power(power) => {
				for i in 0..self.slots.len() {
					self.system_event(i, &SystemEvent::Power(*power));
				}
			},
			Op::Spelling(words) => {
				crate::spelling::command(self.target().doc(), words.as_deref());
				self.frame();
			},
			Op::Clipboard(fill) => self.clipboard = fill.data()?,
		}
		Ok(None)
	}

	/// Delivers a system event to document `i` (through its
	/// [`System`](crate::System)), timed as input, then updates.
	fn system_event(&mut self, i: usize, event: &SystemEvent) {
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let pane = self.pane(i);
		if let Some(system) = pane.system() {
			system.observe(event);
		}
		pane.system_event(event);
		self.wants = true;
		self.input_ms += ms_since(start);
		self.input_cpu += perf::thread_cpu_ms() - cpu;
		self.frame();
	}

	/// `drop`: a system drag carrying `data` enters the target document at
	/// `target`, moves over it and drops with the operation it chose (the
	/// result, `{"at":[x,y],"op":…}`; `hold`: stays over it, `"held":true`);
	/// fails when it was rejected (the drag then leaves).
	fn drop_at(
		&mut self,
		target: &ClickTarget,
		data: &platform::DragData,
		only: Option<platform::DropOp>,
		hold: bool,
	) -> Result<Value, String> {
		let at = match target {
			ClickTarget::At(at) => *at,
			ClickTarget::Selector(selector) => dump::center_of(self.target().doc(), selector)?,
		};
		let pos = platform::Point { x: f64::from(at[0]), y: f64::from(at[1]) };
		for event in synth::drag_in(pos, data, only) {
			self.platform(event);
		}
		let answer = self.target().doc().input.drop_operation();
		let Some(op) = answer.map(crate::convert::host_drop_op) else {
			self.platform(platform::Event::DragLeave);
			self.frame();
			return Err(synth::drop_rejected(pos));
		};
		if hold {
			self.frame();
			return Ok(json!({ "at": at, "op": scenario::drop_op_name(op), "held": true }));
		}
		self.platform(platform::Event::Drop { pos, data: data.clone(), op });
		self.frame();
		Ok(json!({ "at": at, "op": scenario::drop_op_name(op) }))
	}

	/// Dismisses the target document's open context menu (then updates);
	/// returns whether one was open.
	fn dismiss_popup(&mut self) -> bool {
		let pane = self.target();
		if !pane.menus().is_some_and(Menus::forget_popup) {
			return false;
		}
		popup_closed(pane);
		self.wants = true;
		self.frame();
		true
	}

	/// Opens and closes the documents' requested context menus, and applies
	/// their system requests (clipboard writes fill the headless clipboard;
	/// titles name their accessibility trees; registration results reach the
	/// documents; the main document's devtools toggle opens or closes them).
	fn settle_menus(&mut self) {
		let mut devtools = false;
		for i in 0..self.slots.len() {
			let pane = self.pane(i);
			if pane.menus().is_some_and(Menus::settle) {
				popup_closed(pane);
				self.wants = true;
			}
			// No page shows headless: every web call fails at once.
			let calls = self.pane(i).web_calls().map_or_default(WebCalls::take);
			for (node, call, _) in calls {
				let result = Err(String::from("a headless session shows no pages"));
				self
					.pane(i)
					.web_report(node, WebReport::Answer { call, result });
				self.wants = true;
			}
			let pane = self.pane(i);
			let doc = pane.doc();
			let (focused, password) = (doc.window_focused(), doc.password_focused());
			let Some(system) = pane.system() else {
				continue;
			};
			system.sync_secure_input(focused, password);
			devtools |= i == 0 && system.take_devtools();
			let copied = system.settle();
			let title = system.title().map(str::to_owned);
			let events = system.take_events();
			if let Some(data) = copied {
				self.clipboard = data;
			}
			if let Some(title) = title {
				self.slots[i].title = title;
			}
			// Results of registration calls, as a window's worker threads
			// deliver them (their own requests settle next frame).
			for event in &events {
				let pane = self.pane(i);
				if let Some(system) = pane.system() {
					system.observe(event);
				}
				pane.system_event(event);
				self.wants = true;
			}
		}
		if devtools {
			if self.devtools.is_some() {
				self.close_devtools();
			} else {
				self.open_devtools();
			}
		}
	}

	/// Opens the devtools on the main document as the companion
	/// [`devtools::NAME`] (once).
	fn open_devtools(&mut self) {
		if self.devtools.is_some() {
			return;
		}
		let (mut inspector, front) = Inspector::open(&self.slots[0].title);
		let wake = Wake::Channel(self.wake.clone());
		inspector.set_waker(wake.clone());
		let options = devtools::options(front.title());
		let viewport = Viewport::of(&options, self.slots[0].viewport.scale);
		let mut doc: Box<dyn Pane> = Box::new(front);
		doc.gpu(&self.gpu.info);
		doc.waker(wake);
		doc.appearance(self.media.dark);
		doc.reduce_motion(self.media.reduce_motion);
		doc.reduce_transparency(self.media.reduce_transparency);
		doc.increase_contrast(self.media.increase_contrast);
		doc.differentiate_without_color(self.media.differentiate_without_color);
		crate::spelling::command(doc.doc(), Some(&[]));
		self.slots.push(Slot {
			name: devtools::NAME,
			title: options.title,
			renderer: Renderer::new(&self.gpu),
			viewport,
			transparent: false,
			pointer: [viewport.width / 2.0, viewport.height / 2.0],
			touches: synth::Touches::default(),
			tooltip: TooltipLayer::default(),
		});
		self.companions.push(doc);
		self.devtools = Some(inspector);
		self.wants = true;
		self.frame();
		self.frame();
	}

	/// Closes the devtools: their agent leaves the main document as it was.
	fn close_devtools(&mut self) {
		let Some(mut inspector) = self.devtools.take() else {
			return;
		};
		inspector.detach(&mut SessionTarget { session: self });
		if let Some(i) = self.slots.iter().position(|s| s.name == devtools::NAME) {
			let (pane, slot, _) = self.parts(i);
			release_images(pane.doc(), &mut slot.renderer);
			self.slots.remove(i);
			self.companions.remove(i - 1);
			if self.target >= i {
				self.target = 0;
			}
		}
		self.wants = true;
		self.frame();
	}

	/// Lets the devtools' agent apply its requests to the main document and
	/// publish (after the main document's update), or closes them when
	/// their window asked to. Returns whether the main document changed
	/// meanwhile (the frame then updates it again).
	fn serve_devtools(&mut self) -> bool {
		let Some(mut inspector) = self.devtools.take() else {
			return false;
		};
		if inspector.closed() {
			self.devtools = Some(inspector);
			self.close_devtools();
			return true;
		}
		// The agent holds the link while it serves, and commands it runs
		// advance the session: the devtools' document sits out meanwhile.
		let target = self.target;
		let parked = self
			.slots
			.iter()
			.position(|s| s.name == devtools::NAME)
			.map(|i| {
				let front = self.companions.remove(i - 1);
				(i, self.slots.remove(i), front)
			});
		let generation = self.app.doc().generation();
		inspector.serve(&mut SessionTarget { session: self });
		if let Some((i, slot, front)) = parked {
			self.slots.insert(i, slot);
			self.companions.insert(i - 1, front);
		}
		self.target = target;
		self.devtools = Some(inspector);
		self.app.doc().generation() != generation
	}

	/// Tells the main document the system settings, with the devtools'
	/// overrides, that changed since it last heard, and draws a frame.
	fn push_media(&mut self) {
		let media = self.media.emulated(self.emulated);
		media.apply(&mut self.app, &mut self.applied);
		self.wants = true;
		self.frame();
	}

	/// Document `i`'s timeline time (ms): the main document's runs on the
	/// devtools' clock.
	fn time_of(&self, i: usize) -> f64 {
		if i == 0 {
			self.main_clock.at(self.doc_now)
		} else {
			self.doc_now
		}
	}

	/// Hands the frame `sample` to the devtools' agent (Performance).
	fn devtools_frame(&mut self, sample: &perf::Sample, gpu: Option<f64>) {
		if let Some(inspector) = &mut self.devtools {
			let pending = self.perf.as_ref().map_or_default(Perf::pending);
			let stats = devtools::frame_stats(sample, gpu, pending, self.now);
			inspector.frame(&stats);
		}
	}

	/// The documents' names, comma-separated.
	fn names(&self) -> String {
		self
			.slots
			.iter()
			.map(|s| s.name)
			.collect::<Vec<_>>()
			.join(", ")
	}

	/// Runs a world command and its settle.
	fn world(&mut self, world: &A::World) -> Result<(), ExecError> {
		loop {
			// Counted as input: the UI actions these hooks stand for are.
			let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
			let settle = world.run(&mut self.app)?;
			if self.perf.is_some() {
				self.input_ms += ms_since(start);
				self.input_cpu += perf::thread_cpu_ms() - cpu;
			}
			self.wants = true;
			match settle {
				Settle::After(ms) => {
					if ms > 0.0 {
						self.advance(ms);
					} else {
						self.frame();
					}
					return Ok(());
				},
				Settle::Until { done, then } => {
					self.wait_for(done)?;
					self.advance(then);
					return Ok(());
				},
				Settle::Retry(ready) => self.wait_for(ready)?,
			}
		}
	}

	/// Lets virtual time follow the wall clock, applying background results,
	/// until `done` holds.
	fn wait_for(&mut self, done: fn(&A) -> bool) -> Result<(), String> {
		let start = Instant::now();
		let mut last = start;
		while !done(&self.app) {
			if start.elapsed() > A::TIMEOUT {
				return Err(format!("timed out after {}s", A::TIMEOUT.as_secs()));
			}
			if self.wakes.recv_timeout(Duration::from_millis(20)).is_ok() {
				self.refresh();
			}
			let elapsed = ms_since(last);
			last = Instant::now();
			self.advance(elapsed.max(FRAME_MS));
		}
		Ok(())
	}

	/// Applies pending wakes to every document.
	fn poll_wakes(&mut self) {
		if self.wakes.try_recv().is_ok() {
			self.refresh();
		}
	}

	/// Between `serve`'s commands, as a window between inputs: virtual time
	/// follows the wall clock whenever something happens, background results
	/// (a pane's output, a finished fetch) are applied as they arrive,
	/// animations they start run on and timers fire when due. A shell waiting
	/// for the terminal's answer gets it while no command runs. Quiet
	/// stretches pass in one step, without frames.
	pub fn idle(&mut self) {
		let now = Instant::now();
		let at = *self.idle_at.get_or_insert(now);
		let elapsed = (now - at).as_secs_f64() * 1000.0;
		let mut woke = false;
		while self.wakes.try_recv().is_ok() {
			woke = true;
		}
		let due = self
			.app
			.next_timer_due()
			.is_some_and(|due| due <= self.main_clock.at(self.doc_now + elapsed));
		if !woke && !due && !self.idle_more {
			return;
		}
		self.idle_at = Some(now);
		if woke {
			self.refresh();
		}
		let quiet = elapsed - FRAME_MS;
		if !self.idle_more && quiet > 0.0 {
			self.now += quiet;
			if !self.frozen {
				self.doc_now += quiet;
			}
		}
		self.idle_more = self.advance(if self.idle_more { elapsed } else { FRAME_MS });
	}

	/// Refreshes every document.
	fn refresh(&mut self) {
		while self.wakes.try_recv().is_ok() {}
		if let Some(perf) = &mut self.perf {
			perf.woke();
		}
		for i in 0..self.slots.len() {
			self.pane(i).refresh();
		}
		self.wants = true;
		self.deliver_queued();
	}

	/// Ends a turn that ran app code, as a window's turns end: delivers the
	/// events stencil-ui queued in every document (Focus, Blur, Input,
	/// Scroll, …) that nothing delivered yet. Input handling and a frame's
	/// update deliver what they queue; wakes, menu and system hooks and app
	/// code after the update do not. Without this, a later input's handlers
	/// would run before the events an earlier turn queued, and a stale Focus
	/// would reach its handlers after focus moved on. Returns whether a
	/// handler ran (the window then draws another frame).
	fn deliver_queued(&mut self) -> bool {
		let mut ran = false;
		for i in 0..self.slots.len() {
			ran |= self.pane(i).dispatch_pending();
		}
		self.wants |= ran;
		ran
	}

	/// Resumes the document timeline after `freeze-anims`.
	pub const fn thaw(&mut self) {
		self.frozen = false;
	}

	/// Advances virtual time by `ms` in 120 Hz frames (at least one frame),
	/// shortened to land on each frame a recording is due. Returns whether
	/// the last frame animated.
	fn advance(&mut self, ms: f64) -> bool {
		let target = self.now + ms.max(0.0);
		loop {
			let mut next = (self.now + FRAME_MS).min(target);
			if let Some(due) = self.recording.as_ref().and_then(Recording::due)
				&& due > self.now
			{
				next = next.min(due);
			}
			if !self.frozen {
				self.doc_now += next - self.now;
			}
			self.now = next;
			self.poll_wakes();
			let more = if self.perf.is_some() {
				self.timed_frame();
				self.deliver_queued();
				self.wants
			} else {
				let mut ticking = false;
				for i in 0..self.slots.len() {
					let (now, doc_now) = (self.now, self.time_of(i));
					let pane = self.pane(i);
					pane.doc().set_time(doc_now);
					ticking |= pane.tick(now);
				}
				let start = Instant::now();
				let more = self.frame() || ticking;
				// Untimed: the devtools see each frame's update alone.
				if self.devtools.is_some() {
					let sample = perf::Sample {
						update: ms_since(start),
						why: perf::Why::of(self.app.doc(), ticking, more),
						..perf::Sample::default()
					};
					self.devtools_frame(&sample, None);
				}
				more
			};
			self.film();
			if self.now >= target {
				return more;
			}
		}
	}

	/// Captures the recording's frame when it is due. Past a stretch that
	/// passed without frames (`serve`'s quiet time) it takes one and goes on
	/// from there, so the video skips the stretch.
	fn film(&mut self) {
		let Some(rec) = &mut self.recording else {
			return;
		};
		if rec.due().is_none_or(|due| self.now < due) {
			return;
		}
		let Some(i) = self.slots.iter().position(|slot| slot.name == rec.doc) else {
			rec.fail(format!("the document `{}` closed", rec.doc));
			return;
		};
		let now = self.now;
		let (pane, slot, gpu) = self.parts(i);
		let image = capture(pane, gpu, &mut slot.renderer, slot.transparent, now, Caret::Shown);
		if let Some(rec) = &mut self.recording {
			rec.push(image, now);
		}
	}

	/// `record start|speed|stop`.
	fn record(&mut self, cmd: &Record) -> Result<Option<Value>, String> {
		match cmd {
			Record::Start { name, fps, speed } => {
				if let Some(rec) = &self.recording {
					return Err(format!("record: already recording {} (`record stop` first)", rec.name));
				}
				self.frame();
				let name = format!("{name}{}", self.suffix);
				let path = self.out_dir.join(format!("{name}.mp4"));
				let (now, doc) = (self.now, self.slots[self.target].name);
				let (pane, slot, gpu) = self.parts(self.target);
				let first = capture(pane, gpu, &mut slot.renderer, slot.transparent, now, Caret::Shown);
				let rec = Recording::start(name, doc, path, *fps, *speed, first, now)?;
				println!("  record {}", rec.name);
				let reply = json!({ "video": rec.path() });
				self.recording = Some(rec);
				Ok(Some(reply))
			},
			Record::Speed(speed) => {
				let rec = self.recording.as_mut().ok_or("record: not recording")?;
				rec.set_speed(*speed);
				Ok(None)
			},
			Record::Stop => self
				.stop_recording()
				.unwrap_or_else(|| Err("record: not recording".to_owned()))
				.map(Some),
		}
	}

	/// Ends the running recording, waiting for its file: what `record stop`
	/// replies, `None` when nothing records.
	pub fn stop_recording(&mut self) -> Option<Result<Value, String>> {
		let rec = self.recording.take()?;
		let name = rec.name.clone();
		let done = rec.finish();
		if let Ok(video) = &done {
			let seconds = video["seconds"].as_f64().unwrap_or_default();
			let (frames, encoded) = (&video["frames"], &video["encoded"]);
			println!("  video {name}  ({frames} frames, {encoded} encoded, {seconds:.2}s)");
		}
		Some(done)
	}

	/// Brings every document up to date at the current time (a display
	/// frame's update, or the forced update after input). Returns whether
	/// animations need another frame.
	fn frame(&mut self) -> bool {
		self.poll_wakes();
		self.settle_menus();
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let mut more = false;
		// Serving may close the devtools, and their document with them.
		let mut i = 0;
		while i < self.slots.len() {
			let now = self.time_of(i);
			more |= self.update_pane(i, now, false);
			// The agent's requests and overlay apply before the frame shows.
			if i == 0 && self.serve_devtools() {
				more |= self.update_pane(0, now, false);
			}
			i += 1;
		}
		self.timings.update = ms_since(start);
		self.frames += 1;
		if self.perf.is_some() {
			// Outside a display frame: the window pays this while handling input.
			self.input_ms += self.timings.update;
			self.input_cpu += perf::thread_cpu_ms() - cpu;
		}
		self.deliver_queued() || more
	}

	/// One display frame of the main document with timing: tick and update,
	/// then, when the window would draw it, paint and an offscreen render of
	/// the window's frame (companions update untimed).
	fn timed_frame(&mut self) {
		let _frame = tracing::trace_span!("frame").entered();
		self.settle_menus();
		for i in 1..self.slots.len() {
			let (now, doc_now) = (self.now, self.time_of(i));
			let pane = self.pane(i);
			pane.doc().set_time(doc_now);
			pane.tick(now);
			self.update_pane(i, doc_now, false);
		}
		let main_now = self.time_of(0);
		let timer_due = self.app.next_timer_due().is_some_and(|due| due <= main_now);
		let draw = self.wants || timer_due;
		// Thread CPU clock minus the input's share, so the difference at the
		// end includes it.
		let cpu = perf::thread_cpu_ms() - std::mem::take(&mut self.input_cpu);
		let mut sample =
			perf::Sample { input: std::mem::take(&mut self.input_ms), ..perf::Sample::default() };
		// Style and layout forced by input since the last frame stay in
		// `flush_times` and count toward this frame, as in the window.
		// The ticks read the frame's document time, as the window's do.
		self.app.doc().set_time(main_now);
		let start = Instant::now();
		// A tick asking for frames draws them, as in the window.
		let span = tracing::trace_span!("tick").entered();
		let ticking = Pane::tick(&mut self.app, self.now);
		drop(span);
		sample.tick = ms_since(start);
		let start = Instant::now();
		let span = tracing::trace_span!("update").entered();
		let more = self.update_pane(0, main_now, true) || ticking;
		let more = (self.serve_devtools() && self.update_pane(0, main_now, true)) || more;
		drop(span);
		self.frames += 1;
		sample.update = ms_since(start);
		sample.flushed(std::mem::take(&mut self.app.doc().flush_times));
		// The elements behind the counts (`STENCIL_PERF_NODES`), from here
		// on for the next frame too.
		let trace = if self.perf.as_ref().is_some_and(Perf::traces_nodes) {
			self
				.app
				.doc()
				.work_trace
				.replace(stencil_ui::WorkTrace::default())
		} else {
			None
		};
		self.wants = more;
		// Fragment recordings the update asked for paint with this frame, as
		// in the window (which paints whenever its document needs it).
		let draw = draw || self.app.doc().fragment_record_pending();
		// The window keeps presenting its last frame while nothing changed.
		if !draw || !self.app.doc().needs_paint() {
			if let Some(perf) = &mut self.perf {
				perf.idle(more, None);
			}
			return;
		}
		let slot = &mut self.slots[0];
		let Viewport { width, height, scale } = slot.viewport;
		let (w, h) = ((width * scale).round() as u32, (height * scale).round() as u32);
		let clear = crate::clear_color(Pane::background(&mut self.app), slot.transparent);
		slot
			.renderer
			.set_options(&self.gpu, &Pane::render_options(&mut self.app));
		let start = Instant::now();
		let doc = self.app.doc();
		let span = tracing::trace_span!("paint").entered();
		let (scene, mut glyphs) = doc.frame(&self.gpu, &mut slot.renderer);
		drop(span);
		sample.paint = ms_since(start);
		let span = tracing::trace_span!("render").entered();
		slot
			.renderer
			.render_offscreen(&self.gpu, scene, &mut glyphs, w, h, scale, clear);
		drop(span);
		sample.painted(std::mem::take(&mut self.app.doc().paint_counts));
		sample.gfx = slot.renderer.frame_timings();
		sample.thread = perf::thread_cpu_ms() - cpu;
		sample.why = perf::Why::of(self.app.doc(), ticking, more);
		// Untimed: the next frame starts on an idle GPU (the window has the
		// swapchain's back-pressure instead), and this frame's GPU time is in.
		self.gpu.wait_idle();
		slot.renderer.poll_gpu_timing(&self.gpu);
		let gpu = slot.renderer.take_gpu_times();
		self.devtools_frame(&sample, gpu.last().copied());
		if let Some(perf) = &mut self.perf {
			if let Some(trace) = trace {
				perf.nodes(self.app.doc(), trace);
			}
			perf.record(sample, &gpu, None, more);
		}
	}

	/// Feeds one platform event to the target through the window driver's
	/// translation.
	fn platform(&mut self, event: platform::Event) -> bool {
		crate::translate(event).is_some_and(|input| self.input(input))
	}

	/// Feeds one input event to the target; returns whether it was handled.
	fn input(&mut self, event: InputEvent) -> bool {
		self.poll_wakes();
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let _input = tracing::trace_span!("input").entered();
		if self.target == 0
			&& let Some(mut inspector) = self.devtools.take()
		{
			let swallowed = inspector.intercept(&mut SessionTarget { session: self }, &event);
			self.devtools = Some(inspector);
			if swallowed {
				self.wants = true;
				return true;
			}
		}
		let target = self.target();
		let handled = target.input(event);
		let input = &mut target.doc().input;
		let html = input.copied_html.take();
		let copied = input.copied.take();
		let primary = input.primary.take();
		let paste_primary = std::mem::take(&mut input.paste_primary);
		// No system pointer to hide.
		input.hide_pointer = false;
		if let Some(text) = copied {
			self.clipboard = ClipboardData { text: Some(text), html, ..ClipboardData::default() };
		}
		if primary.is_some() {
			self.primary = primary;
		}
		self.wants = true;
		self.input_ms += ms_since(start);
		self.input_cpu += perf::thread_cpu_ms() - cpu;
		// A middle click pastes the headless primary selection at the caret
		// it placed, as Linux hosts do.
		if paste_primary && let Some(text) = self.primary.clone() {
			self.input(InputEvent::Paste(text));
		}
		handled
	}

	/// Edit ▸ Paste from the headless clipboard: the target's
	/// [`Doc::paste`](crate::Doc::paste) first, else its text into the
	/// focused field (`caret`). Returns whether anything took it.
	fn paste(&mut self, caret: bool) -> bool {
		self.poll_wakes();
		let clipboard = self.clipboard.clone();
		if self.target().paste(&clipboard) {
			self.wants = true;
			return true;
		}
		match clipboard.text {
			Some(text) if caret => self.input(InputEvent::Paste(text)),
			_ => false,
		}
	}

	/// Performs an assistive-technology action on the target, timed as
	/// input; returns whether it was performed.
	fn a11y(&mut self, request: &ActionRequest) -> bool {
		self.poll_wakes();
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let performed = self.target().accessibility_action(request);
		self.wants = true;
		self.input_ms += ms_since(start);
		self.input_cpu += perf::thread_cpu_ms() - cpu;
		performed
	}

	/// Moves the pointer to `to` in `steps` interpolated moves (Playwright
	/// `mouse.move`).
	fn move_to(&mut self, to: [f32; 2], steps: u32, mods: Modifiers) {
		let from = self.slots[self.target].pointer;
		for i in 1..=steps.max(1) {
			let t = i as f32 / steps.max(1) as f32;
			let x = from[0] + (to[0] - from[0]) * t;
			let y = from[1] + (to[1] - from[1]) * t;
			self.input(InputEvent::PointerMove { x, y, pointer: Pointer::MOUSE, mods });
		}
		self.slots[self.target].pointer = to;
		self.frame();
	}

	/// Moves the pointer to `to` in one move (the cursor sits where a
	/// trackpad gesture happens); returns it as a platform point.
	fn move_to_point(&mut self, to: [f32; 2]) -> platform::Point {
		self.move_to(to, 1, Modifiers::default());
		platform::Point { x: f64::from(to[0]), y: f64::from(to[1]) }
	}

	/// Feeds a gesture's events to the target on the virtual clock: each
	/// after its frames have passed, then a final update.
	fn play(&mut self, script: Script) {
		for (frames, event) in script {
			if frames > 0 {
				self.advance(f64::from(frames) * FRAME_MS);
			}
			self.platform(event);
		}
		self.frame();
	}

	/// One key press: key down, then (when the app did not consume it and a
	/// text field is focused) the IME's `commit`, if it commits on the key,
	/// and the text or editing command macOS's key bindings would deliver,
	/// then key up. `typed` is the character for `type`, which takes the
	/// harness's per-key delay.
	fn press(
		&mut self,
		key: platform::Key,
		mods: platform::Modifiers,
		typed: Option<char>,
		commit: Option<&str>,
	) {
		let (ui_key, ui_mods) = (crate::key(key), crate::modifiers(mods));
		let (code, unshifted) = platform::us_physical(key);
		let physical = stencil_ui::Physical { code, unshifted };
		let down =
			InputEvent::KeyDown { key: ui_key.clone(), mods: ui_mods, repeat: false, physical };
		let handled = self.input(down);
		let caret = self.target().doc().input.caret.is_some();
		if !handled {
			if caret && let Some(text) = commit {
				self.input(InputEvent::Text(text.to_owned()));
			}
			match synth::edit_command(key, mods) {
				Some(platform::EditCommand::Paste) => {
					self.paste(caret);
				},
				Some(command) if caret => {
					self.input(InputEvent::Command(crate::edit_command(command)));
				},
				None if caret => {
					if let Some(text) = typed
						.map(String::from)
						.or_else(|| synth::key_text(key, mods))
					{
						self.input(InputEvent::Text(text));
					}
				},
				Some(_) | None => {},
			}
		}
		if typed.is_some() {
			self.advance(TYPE_DELAY_MS);
		}
		self.input(InputEvent::KeyUp { key: ui_key, mods: ui_mods, physical });
	}

	/// Renders the target and writes `<name><suffix>.png` plus its layout
	/// dump.
	fn shot(&mut self, name: &str) -> Result<Value, String> {
		self.frame();
		let start = Instant::now();
		let now = self.now;
		let (pane, slot, gpu) = self.parts(self.target);
		let image = capture(pane, gpu, &mut slot.renderer, slot.transparent, now, Caret::Hidden);
		self.timings.render = ms_since(start);
		let name = format!("{name}{}", self.suffix);
		let (scenario, out_dir) = (self.scenario.clone(), self.out_dir.clone());
		let shot = write_shot(self.target().doc(), &image, &out_dir, A::NAME, &scenario, &name)?;
		println!("  shot {name}  ({} elements)", shot["elements"]);
		Ok(shot)
	}

	/// Runs one control-protocol line (a [`Control`] command or a scenario
	/// line). Returns the reply result and whether it was `quit`.
	pub fn control(&mut self, line: &str) -> (Result<Option<Value>, String>, bool) {
		let _span = tracing::trace_span!("control", head = line.split_whitespace().next()).entered();
		// The command keeps its own time; animations it starts run on after.
		self.idle_at = None;
		self.idle_more = true;
		let Some(control) = Control::parse(line) else {
			let result = match scenario::parse_line::<A::World>(line) {
				Ok(None) => Ok(None),
				Ok(Some(cmd)) => self.exec(&cmd).map_err(|e| e.to_string()),
				Err(msg) => Err(msg),
			};
			return (result, false);
		};
		let control = match control {
			Ok(control) => control,
			Err(msg) => return (Err(msg), false),
		};
		let result = match control {
			Control::Dump(selector) => {
				let scenario = self.scenario.clone();
				dump::dump_json(self.target().doc(), A::NAME, &scenario, selector.as_deref()).map(Some)
			},
			Control::Tree(selector) => {
				dump::tree_json(self.target().doc(), selector.as_deref()).map(Some)
			},
			Control::Pick(x, y) => Ok(Some(dump::pick_json(self.target().doc(), x, y))),
			Control::State => Ok(Some(self.app.state())),
			Control::Stats => Ok(Some(self.stats())),
			Control::Layers => {
				// Headless frames paint only while timed: bring the display list up
				// to date as the window's next paint would.
				let (pane, slot, gpu) = self.parts(self.target);
				if pane.doc().needs_paint() {
					pane.doc().scene(gpu, &mut slot.renderer);
				}
				Ok(Some(control::layers_json(pane.doc())))
			},
			Control::A11y => {
				let (pane, slot, _) = self.parts(self.target);
				Ok(Some(control::a11y_json(pane.doc(), Some(slot.title.as_str()))))
			},
			Control::Menus => Ok(Some(
				self
					.target()
					.menus()
					.map_or_else(no_menus_json, |menus| menus.json()),
			)),
			Control::Css(cmd) => {
				let result = control::css_json(self.target().doc(), &cmd);
				if result.is_ok() {
					self.frame();
				}
				result.map(Some)
			},
			Control::System => {
				self.settle_menus();
				self.deliver_queued();
				let mut system = self
					.target()
					.system()
					.map_or_else(no_system_json, |system| system.json());
				system["secrets"] = self.secrets.json();
				Ok(Some(system))
			},
			Control::Perf(PerfCmd::Summary) => self
				.perf
				.as_ref()
				.map(Perf::summary)
				.map(Some)
				.ok_or_else(|| "perf: timing is off (`perf on`)".to_owned()),
			Control::Perf(PerfCmd::Mark) => match &mut self.perf {
				Some(perf) => {
					perf.mark();
					Ok(None)
				},
				None => Err("perf: timing is off (`perf on`)".to_owned()),
			},
			Control::Perf(PerfCmd::Since) => self
				.perf
				.as_ref()
				.ok_or_else(|| "perf: timing is off (`perf on`)".to_owned())
				.and_then(Perf::since)
				.map(Some),
			Control::Perf(cmd) => {
				match cmd {
					PerfCmd::On | PerfCmd::Off => self.set_perf(cmd == PerfCmd::On),
					_ => {
						if let Some(perf) = &mut self.perf {
							perf.reset();
						}
					},
				}
				Ok(None)
			},
			Control::Resize(w, h) => {
				let scale = self.slots[self.target].viewport.scale;
				self.set_viewport(self.target, Viewport { width: w, height: h, scale });
				self.frame();
				Ok(None)
			},
			Control::Trace(cmd) => control::trace_json(&cmd),
			Control::Quit => return (Ok(None), true),
			Control::WebCall { .. } | Control::WebReports(_) => {
				Err(String::from("a headless session shows no pages"))
			},
		};
		(result, false)
	}

	/// `stats`: clocks, frame count, the target document's size, viewport,
	/// pointer, cursor, what keeps frames coming, its drag out of the window,
	/// its web views, phase timings, its renderer's GPU memory.
	fn stats(&mut self) -> Value {
		let gpu = {
			let (pane, slot, gpu) = self.parts(self.target);
			control::gpu_json(gpu, &slot.renderer, pane.doc())
		};
		let slot = &self.slots[self.target];
		let (name, viewport, pointer) = (slot.name, slot.viewport, slot.pointer);
		let frozen = self.frozen || (self.target == 0 && self.main_clock.frozen());
		let (now, doc_now, frames, timings) =
			(self.now, self.time_of(self.target), self.frames, self.timings);
		let target = self.target();
		let next = target.next_timer_due();
		let doc = target.doc();
		json!({
			"target": name,
			"now": now,
			"docNow": doc_now,
			"frozen": frozen,
			"frames": frames,
			"nodes": doc.nodes.len(),
			"images": doc.images.len(),
			"viewport": [viewport.width, viewport.height, viewport.scale],
			"pointer": pointer,
			"cursor": doc.input.cursor.to_string(),
			"animating": control::animating_json(doc, next, doc_now),
			"drag": control::drag_json(doc),
			"webviews": dump::webviews_json(doc),
			"ms": { "update": timings.update, "render": timings.render },
			"gpu": gpu,
		})
	}
}

/// The main document as the devtools' agent reaches it.
struct SessionTarget<'a, A: App> {
	/// The session (its devtools taken out while this lives).
	session: &'a mut Session<A>,
}

impl<A: App> Target for SessionTarget<'_, A> {
	fn document(&mut self) -> &mut Document {
		Pane::doc(&mut self.session.app)
	}

	fn title(&self) -> String {
		self.session.slots[0].title.clone()
	}

	fn now(&self) -> f64 {
		self.session.now
	}

	fn listeners(&mut self, node: NodeId) -> Vec<(EventKind, bool)> {
		HasUi::ui(&mut self.session.app).listeners(node)
	}

	fn remove_listeners(&mut self, node: NodeId, kind: EventKind) {
		HasUi::ui(&mut self.session.app).off(node, kind);
	}

	fn input(&mut self, event: InputEvent) -> bool {
		self.session.wants = true;
		Pane::input(&mut self.session.app, event)
	}

	fn click(&mut self, node: NodeId) -> bool {
		self.session.wants = true;
		Ui::click(&mut self.session.app, <A as HasUi>::ui, node)
	}

	fn state(&mut self) -> Value {
		self.session.app.state()
	}

	fn menus(&mut self) -> Value {
		Pane::menus(&mut self.session.app).map_or_else(no_menus_json, |m| m.json())
	}

	fn system(&mut self) -> Value {
		Pane::system(&mut self.session.app).map_or_else(no_system_json, |s| s.json())
	}

	fn emulate(&mut self, media: &Media) {
		let session = &mut *self.session;
		let was = std::mem::replace(&mut session.emulated, *media);
		session
			.media
			.emulated(*media)
			.apply(&mut session.app, &mut session.applied);
		if was.focused != media.focused {
			let focused = media.focused.unwrap_or(session.media.focused);
			Pane::input(&mut session.app, InputEvent::WindowFocus(focused));
		}
		session.wants = true;
	}

	fn viewport(&self) -> [f32; 3] {
		let Viewport { width, height, scale } = self.session.slots[0].viewport;
		[width, height, scale]
	}

	fn set_viewport(&mut self, width: f32, height: f32, scale: Option<f32>) {
		let scale = scale.unwrap_or(self.session.slots[0].viewport.scale);
		self
			.session
			.set_viewport(0, Viewport { width, height, scale });
		self.session.wants = true;
	}

	fn clock(&mut self, clock: Clock) {
		let session = &mut *self.session;
		let now = session.doc_now;
		match clock {
			Clock::Run { rate } => {
				session.thaw();
				session.main_clock.thaw(now);
				session.main_clock.set_rate(now, rate);
			},
			Clock::Freeze => session.main_clock.freeze(now),
			Clock::MotionAt(ms) => {
				session.main_clock.freeze(now);
				Pane::doc(&mut session.app).seek_animations(ms);
			},
		}
		session.wants = true;
	}

	fn run(&mut self, command: &str) -> Result<Value, String> {
		if let Ok(Some(op @ (Op::Devtools(_) | Op::Target(_)))) = scenario::parse_op(command) {
			return Err(format!("{}: not from the devtools", op.name()));
		}
		let target = std::mem::replace(&mut self.session.target, 0);
		let (result, _) = self.session.control(command);
		self.session.target = target.min(self.session.slots.len() - 1);
		result.map(Option::unwrap_or_default)
	}

	fn copy(&mut self, text: &str) {
		self.session.clipboard =
			ClipboardData { text: Some(text.to_owned()), ..ClipboardData::default() };
	}

	fn gpu_memory(&mut self, largest: usize) -> Option<stencil_devtools::GpuMemory> {
		Some(stencil_devtools::GpuMemory {
			renderer: self.session.slots[0].renderer.memory(largest),
			device:   self.session.gpu.allocated(),
		})
	}
}

/// A headless context menu of `pane` closed: releases the button it would
/// have swallowed, then tells the document.
fn popup_closed(pane: &mut dyn Pane) {
	if let Some(release) = swallowed_release(pane.doc()) {
		pane.input(release);
	}
	pane.menu_closed();
}

/// Writes a rendered frame to `<out_dir>/<name>.png` plus its layout dump
/// `<name>.layout.json`; returns the paths and sizes.
///
/// # Errors
/// Creating the directory or writing a file failed.
pub fn write_shot(
	doc: &mut stencil_ui::Document,
	image: &gfx::Image,
	out_dir: &Path,
	page: &'static str,
	scenario: &str,
	name: &str,
) -> Result<Value, String> {
	let write_err = |path: &Path| {
		let path = path.to_owned();
		move |err: std::io::Error| format!("cannot write {}: {err}", path.display())
	};
	fs::create_dir_all(out_dir).map_err(write_err(out_dir))?;
	let png = out_dir.join(format!("{name}.png"));
	image.save_png(&png).map_err(write_err(&png))?;
	let elements = dump::elements(doc);
	let header = dump::Header::new(doc, page, scenario, name);
	let layout = out_dir.join(format!("{name}.layout.json"));
	fs::write(&layout, dump::layout_json(&header, &elements)).map_err(write_err(&layout))?;
	Ok(json!({
		"png": png,
		"layout": layout,
		"elements": elements.len(),
		"size": [image.width, image.height],
	}))
}

/// Runs one scenario file on fresh documents of `session`, in the `dark`
/// appearance, writing shots to `out_dir` with `suffix` after their names.
/// Returns the shot names.
///
/// Like the harness, leading `size` commands pick the initial viewport so the
/// page boots at that size. App commands the app does not implement yet are
/// reported and skipped; every other failure stops the run.
///
/// # Errors
/// The file cannot be read or parsed, the app does not boot, or a step
/// failed.
pub fn run_file<A: App>(
	session: &mut Session<A>,
	path: &Path,
	out_dir: PathBuf,
	sizing: SizeOverride,
	dark: bool,
	suffix: &'static str,
) -> Result<Vec<String>, RunError> {
	run_file_observed(session, path, out_dir, sizing, dark, suffix, &mut |_, _| {})
}

/// [`run_file`], calling `seen` with the session and the shot name after
/// every `shot` step and once more (with `"end"`) when the scenario is over.
pub fn run_file_observed<A: App>(
	session: &mut Session<A>,
	path: &Path,
	out_dir: PathBuf,
	sizing: SizeOverride,
	dark: bool,
	suffix: &'static str,
	seen: &mut dyn FnMut(&mut Session<A>, &str),
) -> Result<Vec<String>, RunError> {
	let file = path.display().to_string();
	let _span = tracing::debug_span!("scenario", file = %file).entered();
	let source = fs::read_to_string(path)
		.map_err(|source| RunError::Read { path: path.to_owned(), source })?;
	let steps = scenario::parse::<A::World>(&source, &file)?;
	tracing::debug!(steps = steps.len(), "running a scenario");
	let name = path
		.file_stem()
		.map_or_else(|| "scenario".to_owned(), |s| s.to_string_lossy().into_owned());

	let mut viewport = Viewport::of(&A::window(), 2.0);
	if let Some(scale) = sizing.scale {
		viewport.scale = scale;
	}
	let mut first = 0;
	while let Some(Step { cmd: Command::Op(Op::Size { w, h, scale }), .. }) = steps.get(first) {
		[viewport.width, viewport.height] = [*w, *h];
		if let Some(s) = scale {
			viewport.scale = *s;
		}
		first += 1;
	}
	if let Some([w, h]) = sizing.size {
		[viewport.width, viewport.height] = [w, h];
	}

	println!("{name}{suffix}  ({}x{}@{})", viewport.width, viewport.height, viewport.scale);
	let step_err = |step: &Step<A::World>, message: String| RunError::Step {
		file: file.clone(),
		line: step.line,
		src: step.src.clone(),
		message,
	};
	session
		.open(&name, out_dir, viewport, dark, suffix)
		.map_err(|message| RunError::Step {
			file: file.clone(),
			line: 0,
			src: String::new(),
			message,
		})?;
	let mut shots = Vec::new();
	for step in &steps[first..] {
		let _step = tracing::trace_span!("step", line = step.line).entered();
		match session.exec(&step.cmd) {
			Ok(_) => {},
			Err(ExecError::Unsupported(what)) => {
				eprintln!(
					"  {file}:{}: skipped `{}` ({what} is not implemented yet)",
					step.line, step.cmd
				);
			},
			Err(ExecError::Failed(message)) => return Err(step_err(step, message)),
			Err(ExecError::Stop(reason)) => {
				eprintln!("  {file}:{}: stopped: {reason}", step.line);
				break;
			},
		}
		if let Command::Op(Op::Shot(shot)) = &step.cmd {
			seen(session, shot);
			shots.push(format!("{shot}{suffix}"));
		}
	}
	if let Some(Err(message)) = session.stop_recording() {
		let src = String::from("record stop");
		return Err(RunError::Step {
			file,
			line: steps.last().map_or_default(|s| s.line),
			src,
			message,
		});
	}
	seen(session, "end");
	Ok(shots)
}

#[cfg(test)]
mod tests {
	use std::fmt;

	use stencil_ui::{
		DragData, DragOps, DropOp, EventKind, HasUi, InlineStyle, Ui, css::Property as P,
	};

	use super::*;
	use crate::{
		Action, Doc, Menu,
		grammar::{Form, Grammar, Token},
		scenario::World,
	};

	/// A document with a menu bar whose right clicks open a context menu,
	/// logging what its menu hooks see.
	struct Notes {
		/// The UI.
		ui:    Ui<Self>,
		/// Its menus.
		menus: Menus,
		/// Chosen action ids and `closed` per closed context menu.
		log:   Vec<String>,
	}

	impl HasUi for Notes {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Notes {
		fn menus(&mut self) -> Option<&mut Menus> {
			Some(&mut self.menus)
		}

		fn menu_action(&mut self, id: &str) {
			self.log.push(id.to_owned());
		}

		fn menu_closed(&mut self) {
			self.log.push("closed".to_owned());
		}
	}

	/// No world commands (never parsed).
	struct NoWorld<A>(std::marker::PhantomData<A>);

	impl<A> fmt::Display for NoWorld<A> {
		fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
			Ok(())
		}
	}

	impl<A> Grammar for NoWorld<A> {
		const FORMS: &'static [Form] = &[];

		fn claim(_: &[Token]) -> Option<Result<Self, String>> {
			None
		}
	}

	impl<A> World for NoWorld<A> {
		type App = A;

		fn run(&self, _: &mut A) -> Result<Settle<A>, CommandError> {
			Ok(Settle::NONE)
		}
	}

	impl App for Notes {
		type World = NoWorld<Self>;

		const NAME: &'static str = "notes";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			let root = ui.root();
			ui.on(root, EventKind::PointerDown, |notes: &mut Self, event| {
				if event.button == PointerButton::Secondary {
					let menu = Menu::new()
						.item(Action::new("cut", "Cut").keys("CmdOrCtrl+X"))
						.item(Action::new("paste", "Paste").enabled(false));
					notes.menus.popup(menu, event.x, event.y);
				}
			});
			let view = Menu::new()
				.item(Action::new("wrap", "Wrap").checked(true))
				.item(Action::new("zoom", "Zoom").enabled(false));
			let mut menus = Menus::default();
			menus.set_bar(Some(Menu::new().submenu("View", view)));
			Ok(Self { ui, menus, log: Vec::new() })
		}
	}

	#[test]
	fn menu_commands_choose_and_dismiss_like_native_menus() {
		let mut session = Session::<Notes>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("menus", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let mut run = |line: &str| session.control(line).0;
		let log = |session: &mut Session<Notes>| std::mem::take(&mut session.app().log);

		run("menu wrap").expect("bar item");
		for missing in ["zoom", "nope", "cut"] {
			assert_eq!(
				run(&format!("menu {missing}")),
				Err(format!("no enabled menu item `{missing}`"))
			);
		}
		assert_eq!(run("menu-close"), Err("menu-close: no open context menu".to_owned()));

		run("click 10 20 right").expect("right click");
		let menus = run("menus").expect("menus").expect("json");
		assert_eq!(menus["popup"]["at"], json!([10.0, 20.0]));
		assert_eq!(
			menus["popup"]["items"][0],
			json!({
				"id": "cut", "label": "Cut", "enabled": true, "accelerator": "CmdOrCtrl+X"
			})
		);
		assert_eq!(menus["bar"][0]["items"][0]["checked"], json!(true));
		assert_eq!(run("menu paste"), Err("no enabled menu item `paste`".to_owned()));
		run("menu cut").expect("popup item");
		assert_eq!(run("menus").expect("menus").expect("json")["popup"], Value::Null);

		run("click 10 20 right").expect("right click");
		run("click 30 40").expect("dismissing click");
		assert_eq!(run("menus").expect("menus").expect("json")["popup"], Value::Null);
		drop(run);
		assert_eq!(log(&mut session), ["wrap", "cut", "closed", "closed"]);
	}

	/// A document whose wakes and updates move focus by app code, logging
	/// the focus events its two focusable elements hear and its presses.
	struct Relay {
		/// The UI.
		ui:        Ui<Self>,
		/// The focusable elements.
		fields:    [stencil_ui::NodeId; 2],
		/// The element the next wake focuses.
		on_wake:   Option<stencil_ui::NodeId>,
		/// The element the next update focuses, after the update's own
		/// delivery of queued events.
		on_update: Option<stencil_ui::NodeId>,
		/// `focus N`, `focusin N` and `down` as handlers run.
		log:       Vec<String>,
	}

	impl HasUi for Relay {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Relay {
		fn update(&mut self, now_ms: f64) -> bool {
			let more = crate::update(self, now_ms);
			if let Some(node) = self.on_update.take() {
				self.ui.focus(node);
			}
			more
		}

		fn refresh(&mut self) {
			if let Some(node) = self.on_wake.take() {
				self.ui.focus(node);
			}
		}
	}

	impl App for Relay {
		type World = NoWorld<Self>;

		const NAME: &'static str = "relay";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			ui.add_sheet("relay.css", "div{height:50px}");
			let body = ui.body();
			let fields = [0, 1].map(|n| {
				let node = ui.create(stencil_ui::Tag::Div);
				ui.append(body, node);
				ui.set_attr(node, "tabindex", "0");
				ui.on(node, EventKind::Focus, move |relay: &mut Self, _| {
					relay.log.push(format!("focus {n}"));
				});
				ui.on(node, EventKind::FocusIn, move |relay: &mut Self, _| {
					relay.log.push(format!("focusin {n}"));
				});
				node
			});
			let root = ui.root();
			ui.on(root, EventKind::PointerDown, |relay: &mut Self, _| {
				relay.log.push("down".to_owned());
			});
			Ok(Self { ui, fields, on_wake: None, on_update: None, log: Vec::new() })
		}
	}

	/// Presses and releases the primary button at `[x, y]` as one input
	/// turn each.
	fn press_at(session: &mut Session<Relay>, [x, y]: [f32; 2]) {
		let (button, pointer, mods) = (PointerButton::Primary, Pointer::MOUSE, Modifiers::default());
		session.input(InputEvent::PointerDown { x, y, button, clicks: 1, pointer, mods });
		session.input(InputEvent::PointerUp { x, y, button, pointer, mods });
	}

	#[test]
	fn focus_queued_by_a_wake_or_after_an_update_arrives_before_the_next_input() {
		let mut session = Session::<Relay>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("relay", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let below = [200.0, 250.0];
		let log = |session: &mut Session<Relay>| std::mem::take(&mut session.app().log);

		// A wake moves focus; the next input comes before any frame.
		let [first, second] = session.app().fields;
		session.app().on_wake = Some(first);
		session.refresh();
		press_at(&mut session, below);
		assert_eq!(log(&mut session), ["focus 0", "focusin 0", "down"]);

		// Frozen frames and input turns still consume pending application wakes.
		session.frozen = true;
		session.app().on_wake = Some(second);
		session.wake.send(()).unwrap();
		session.frame();
		assert_eq!(session.app().ui.focused(), Some(second));
		assert_eq!(log(&mut session), ["focus 1", "focusin 1"]);
		session.app().on_wake = Some(first);
		session.wake.send(()).unwrap();
		press_at(&mut session, below);
		assert_eq!(log(&mut session), ["focus 0", "focusin 0", "down"]);

		// App code after a frame's update moves focus; input follows.
		session.app().on_update = Some(second);
		session.frame();
		press_at(&mut session, below);
		assert_eq!(log(&mut session), ["focus 1", "focusin 1", "down"]);
	}

	/// A document with a drop zone taking files, a plain element and a drag
	/// source, logging drops and drag ends.
	struct Board {
		/// The UI.
		ui:  Ui<Self>,
		/// `drop FILES OP`, `up` and `end OP` as they arrive.
		log: Vec<String>,
	}

	impl HasUi for Board {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Board {}

	impl App for Board {
		type World = NoWorld<Self>;

		const NAME: &'static str = "board";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			ui.add_sheet("board.css", "div{height:50px}");
			let body = ui.body();
			let mut div = |class: &str| {
				let node = ui.create(stencil_ui::Tag::Div);
				ui.append(body, node);
				ui.add_class(node, class);
				node
			};
			let (zone, _plain, source) = (div("zone"), div("plain"), div("src"));
			ui.on(zone, EventKind::DragOver, |_: &mut Self, event| {
				if event.kinds.files > 0 {
					event.set_drop_operation(Some(DropOp::Copy));
				}
			});
			ui.on(zone, EventKind::Drop, |board: &mut Self, event| {
				let files = event.data.as_ref().map(|d| d.files.clone());
				board
					.log
					.push(format!("drop {files:?} {:?}", event.drop_operation()));
			});
			ui.on(source, EventKind::PointerDown, |board: &mut Self, _| {
				let data = DragData { text: Some("hi".to_owned()), ..DragData::default() };
				board
					.ui
					.start_drag(data, None, DragOps::COPY.with(DropOp::Move));
			});
			ui.on(source, EventKind::PointerUp, |board: &mut Self, _| board.log.push("up".to_owned()));
			ui.on(source, EventKind::DragEnd, |board: &mut Self, event| {
				board.log.push(format!("end {:?}", event.drop_operation()));
			});
			Ok(Self { ui, log: Vec::new() })
		}
	}

	#[test]
	fn drop_and_drag_end_commands_play_the_system_drag() {
		let mut session = Session::<Board>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("drags", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let mut run = |line: &str| session.control(line).0;

		let rejected = run("drop .plain file /tmp/a.png").expect_err("plain rejects");
		assert!(rejected.starts_with("drop: rejected at 200 83"), "{rejected}");
		assert!(run("drop .zone text hi").is_err(), "the zone takes files only");
		assert!(run("drop .zone file /tmp/a.png move").is_err(), "copy is not allowed");
		let dropped = run("drop .zone file /tmp/a.png")
			.expect("accepted")
			.expect("json");
		assert_eq!(dropped, json!({ "at": [200.0, 33.0], "op": "copy" }));

		assert_eq!(
			run("drag-end copy"),
			Err("drag-end: no drag out of the window in progress".to_owned())
		);
		run("hover .src").expect("hover");
		run("down").expect("press starts a drag out");
		let drag = run("stats").expect("stats").expect("json")["drag"].clone();
		assert_eq!(drag["source"], json!("div.src"));
		assert_eq!(drag["text"], json!("hi"));
		assert_eq!(drag["allowed"], json!(["copy", "move"]));
		run("drag-end copy").expect("ends the drag");
		assert_eq!(run("stats").expect("stats").expect("json")["drag"], Value::Null);
		drop(run);
		assert_eq!(session.app().log, [
			"drop Some([\"/tmp/a.png\"]) Some(Copy)",
			"up",
			"end Some(Copy)"
		]);
		assert_eq!(session.app().ui.input.pressed(), None, "the swallowed release was delivered");
	}

	/// A document with a web view on `.page` in `.frame`, logging the reports
	/// `.frame` hears.
	struct Page {
		/// The UI.
		ui:  Ui<Self>,
		/// Reports as `.frame` hears them.
		log: Vec<stencil_ui::WebEvent>,
	}

	impl HasUi for Page {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Page {}

	impl App for Page {
		type World = NoWorld<Self>;

		const NAME: &'static str = "page";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			#[expect(
				clippy::literal_string_with_formatting_args,
				reason = "test CSS contains braces"
			)]
			ui.add_sheet("page.css", "body{margin:0}.page{height:80px}");
			let body = ui.body();
			let mut div = |parent, class: &str| {
				let node = ui.create(stencil_ui::Tag::Div);
				ui.append(parent, node);
				ui.add_class(node, class);
				node
			};
			let frame = div(body, "frame");
			let (page, _plain) = (div(frame, "page"), div(frame, "plain"));
			ui.embed_web(page, "https://example.com/");
			ui.on(frame, EventKind::WebView, |page: &mut Self, event| {
				page.log.extend(event.web.clone());
			});
			Ok(Self { ui, log: Vec::new() })
		}
	}

	#[test]
	fn webview_command_reports_to_the_element_with_the_web_view() {
		let mut session = Session::<Page>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("webview", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let mut run = |line: &str| session.control(line).0;

		assert_eq!(
			run("webview .plain title x"),
			Err("no element matching `.plain` has a web view".to_owned())
		);
		run("webview \".frame div\" title \"Example Domain\"").expect("the page's title");
		run("webview .page loading 1").expect("loaded");
		let views = run("stats").expect("stats").expect("json")["webviews"].clone();
		assert_eq!(
			views,
			json!([{
				"element": "div.frame>div.page",
				"url": "https://example.com/",
				"title": "Example Domain",
				"hidden": false,
				"focused": false,
				"box": [0.0, 0.0, 400.0, 80.0],
				"order": 0,
				"radius": [0.0, 0.0, 0.0, 0.0],
				"clip": null,
				"alpha": 1.0,
				"interactive": true,
				"wheel": true,
				"scrollbars": true,
				"transform": null,
				"zoom": 1.0,
				"pageZoom": 1.0,
				"tilted": false,
				"holes": [],
				"frozen": false,
				"standIn": false,
			}])
		);
		drop(run);
		assert_eq!(session.app().log, [
			stencil_ui::WebEvent::Title("Example Domain".to_owned()),
			stencil_ui::WebEvent::Progress(1.0),
		]);
	}

	/// A document whose body holds a focused edit context, logging the text
	/// input it gets and answering Copy with `sel`.
	struct Pad {
		/// The UI.
		ui:  Ui<Self>,
		/// Text input as the edit context got it.
		log: Vec<stencil_ui::BeforeInput>,
	}

	impl HasUi for Pad {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Pad {}

	impl App for Pad {
		type World = NoWorld<Self>;

		const NAME: &'static str = "pad";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			#[expect(
				clippy::literal_string_with_formatting_args,
				reason = "test CSS contains braces"
			)]
			ui.add_sheet("pad.css", "body{margin:0}div{height:80px}");
			let pad = ui.create(stencil_ui::Tag::Div);
			let body = ui.body();
			ui.append(body, pad);
			let context = stencil_ui::EditContext { multiline: true, read_only: false };
			ui.set_edit_context(pad, Some(context));
			ui.on(pad, EventKind::BeforeInput, |pad: &mut Self, event| {
				if let Some(input) = event.before_input.clone() {
					if input == stencil_ui::BeforeInput::Command(stencil_ui::EditCommand::Copy) {
						pad.ui.input.copied = Some("sel".to_owned());
					}
					pad.log.push(input);
				}
				event.prevent();
			});
			ui.focus(pad);
			Ok(Self { ui, log: Vec::new() })
		}
	}

	/// The scenario harness's typing, IME and key commands reach an edit
	/// context the way AppKit's text input would, clipboard included.
	#[test]
	fn scenario_text_input_drives_an_edit_context() {
		use stencil_ui::{BeforeInput, EditCommand};
		let mut session = Session::<Pad>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("pad", PathBuf::new(), viewport, false, "")
			.expect("boots");
		for line in [
			"type \"ab\"",
			"preedit \"か\"",
			"commit \"家\"",
			"key Enter",
			"key Alt+Left",
			"key Meta+c",
			"key Meta+v",
		] {
			session.control(line).0.expect(line);
		}
		assert_eq!(session.app().log, [
			BeforeInput::Insert("a".into()),
			BeforeInput::Insert("b".into()),
			BeforeInput::Preedit { text: "か".into(), cursor: Some((3, 3)) },
			BeforeInput::Insert("家".into()),
			BeforeInput::Command(EditCommand::InsertNewline),
			BeforeInput::Command(EditCommand::MoveWordLeft { extend: false }),
			BeforeInput::Command(EditCommand::Copy),
			BeforeInput::Paste("sel".into()),
		]);
	}

	/// A document whose buttons open a file dialog and a message box and
	/// set Dock and window state, logging its system events.
	struct Desk {
		/// The UI.
		ui:     Ui<Self>,
		/// Its system integration.
		system: crate::System,
		/// Dialog ids its calls returned.
		opened: Vec<platform::DialogId>,
		/// System events as they arrive.
		events: Vec<SystemEvent>,
	}

	impl HasUi for Desk {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Desk {
		fn system(&mut self) -> Option<&mut crate::System> {
			Some(&mut self.system)
		}

		fn system_event(&mut self, event: &SystemEvent) {
			self.events.push(event.clone());
		}
	}

	impl App for Desk {
		type World = NoWorld<Self>;

		const NAME: &'static str = "desk";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			ui.add_sheet("desk.css", "div{height:50px}");
			let body = ui.body();
			let mut div = |class: &str| {
				let node = ui.create(stencil_ui::Tag::Div);
				ui.append(body, node);
				ui.add_class(node, class);
				node
			};
			let (open, ask, status) = (div("open"), div("ask"), div("status"));
			ui.on(open, EventKind::Click, |desk: &mut Self, _| {
				let dialog = platform::OpenDialog { multiple: true, ..Default::default() };
				let id = desk.system.open_dialog(dialog);
				desk.opened.push(id);
			});
			ui.on(ask, EventKind::Click, |desk: &mut Self, _| {
				let id = desk.system.message_box(platform::MessageBox {
					message: "Discard changes?".to_owned(),
					buttons: vec!["Keep".to_owned(), "Discard".to_owned()],
					cancel: Some(0),
					checkbox: Some(("Don't ask again".to_owned(), false)),
					..Default::default()
				});
				desk.opened.push(id);
			});
			ui.on(status, EventKind::Click, |desk: &mut Self, _| {
				desk.system.set_badge(Some("3"));
				desk.system.set_title("Desk — a.txt");
				desk.system.set_progress(platform::Progress::Normal(0.5));
				desk
					.system
					.register_global_shortcut("CmdOrCtrl+Shift+D".parse().expect("accelerator"));
			});
			Ok(Self { ui, system: crate::System::default(), opened: Vec::new(), events: Vec::new() })
		}
	}

	#[test]
	fn accessibility_preferences_and_haptic_replies_reach_document() {
		let mut session = Session::<Desk>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("preferences", PathBuf::new(), viewport, false, "")
			.expect("boots");
		for (word, on) in [("on", true), ("off", false)] {
			for preference in [
				"reduce-motion",
				"reduce-transparency",
				"increase-contrast",
				"differentiate-without-color",
			] {
				session
					.control(&format!("{preference} {word}"))
					.0
					.expect("sets preference");
			}
			let ui = &session.app().ui;
			assert_eq!(ui.reduced_motion, on);
			assert_eq!(ui.reduced_transparency, on);
			assert_eq!(ui.increased_contrast, on);
			assert_eq!(ui.differentiate_without_color, on);
		}
		let id = session
			.app()
			.system
			.haptic(platform::HapticFeedback::Alignment);
		session.control("wait 1").0.expect("flushes request");
		assert!(session.app().events.is_empty());
		session
			.control("haptic-reply unsupported")
			.0
			.expect("answers request");
		assert_eq!(session.app().events, [SystemEvent::Haptic {
			id,
			feedback: platform::HapticFeedback::Alignment,
			result: Err(platform::HostError::Unsupported),
		}]);
		assert!(session.control("haptic-reply submitted").0.is_err());
	}

	#[test]
	fn system_commands_answer_dialogs_and_show_state() {
		let mut session = Session::<Desk>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("system", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let mut run = |line: &str| session.control(line).0;

		assert_eq!(
			run("global-shortcut CmdOrCtrl+Shift+D"),
			Err("global-shortcut: `CmdOrCtrl+Shift+D` is not registered".to_owned())
		);
		run("click .open").expect("opens a dialog");
		run("click .ask").expect("opens a message box");
		let system = run("system").expect("system").expect("json");
		assert_eq!(system["dialogs"][0]["kind"], json!("open"));
		assert_eq!(system["dialogs"][0]["multiple"], json!(true));
		assert_eq!(system["dialogs"][1]["kind"], json!("message"));
		assert_eq!(system["dialogs"][1]["buttons"], json!(["Keep", "Discard"]));
		assert_eq!(
			run("dialog 2 open /x"),
			Err(
				"dialog: dialog 2 is a message dialog (answer it with `dialog button N` or `dialog \
				 cancel`)"
					.to_owned()
			)
		);

		assert_eq!(run("dialog open /a /b"), Ok(Some(json!({ "id": 1 }))));
		assert_eq!(run("dialog button 1 checked"), Ok(Some(json!({ "id": 2 }))));
		assert_eq!(run("dialog cancel"), Err("dialog: no pending dialog".to_owned()));
		assert_eq!(run("system").expect("system").expect("json")["dialogs"], json!([]));

		run("click .status").expect("sets state");
		let system = run("system").expect("system").expect("json");
		assert_eq!(system["badge"], json!("3"));
		assert_eq!(system["title"], json!("Desk — a.txt"));
		assert_eq!(system["progress"], json!({ "state": "normal", "value": 0.5 }));
		assert_eq!(system["shortcuts"], json!(["CmdOrCtrl+Shift+D"]));
		run("global-shortcut CmdOrCtrl+Shift+D").expect("registered now");
		drop(run);

		let desk = session.app();
		let shortcut = "CmdOrCtrl+Shift+D".parse().expect("accelerator");
		assert_eq!(desk.events, [
			SystemEvent::Dialog {
				id:     desk.opened[0],
				result: platform::DialogResult::Open {
					files: vec!["/a".into(), "/b".into()],
					blobs: Vec::new(),
				},
			},
			SystemEvent::Dialog {
				id:     desk.opened[1],
				result: platform::DialogResult::Message { button: 1, checked: true },
			},
			SystemEvent::GlobalShortcut(shortcut),
		]);
	}

	#[test]
	fn global_input_permissions_and_sounds_headless() {
		static MEOW: &[u8] = b"not really audio";
		let mut session = Session::<Desk>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("monitor", PathBuf::new(), viewport, false, "")
			.expect("boots");
		assert_eq!(
			session.control("global-input key").0,
			Err("global-input: no document has the input monitor on".to_owned())
		);
		session.app().system.set_input_monitor(true);
		session.control("global-input key").0.expect("delivers");
		session
			.control("global-input scroll 0 -12.5")
			.0
			.expect("delivers");
		assert_eq!(session.app().events, [
			SystemEvent::GlobalInput(platform::GlobalInput::KeyDown),
			SystemEvent::GlobalInput(platform::GlobalInput::Scroll { dx: 0.0, dy: -12.5 }),
		]);

		let system = &mut session.app().system;
		assert_eq!(system.permission(platform::Permission::Accessibility), None);
		system.request_permission(platform::Permission::Accessibility);
		system.play_sound("meow", platform::Sound { data: MEOW, volume: 1.5, looped: false });
		system.stop_sound("purring");
		session
			.control("permission accessibility on")
			.0
			.expect("grants");
		session
			.control("permission input-monitoring off")
			.0
			.expect("revokes");
		let system = &session.app().system;
		assert_eq!(system.permission(platform::Permission::Accessibility), Some(true));
		assert_eq!(system.permission(platform::Permission::InputMonitoring), Some(false));

		let state = session.control("system").0.expect("system").expect("json");
		assert_eq!(state["inputMonitor"], json!(true));
		assert_eq!(
			state["permissions"],
			json!({
				"accessibility": true, "input-monitoring": false,
			})
		);
		assert_eq!(
			state["log"],
			json!([
				{ "op": "request-permission", "permission": "accessibility" },
				{ "op": "play-sound", "key": "meow", "bytes": MEOW.len(), "volume": 1.0, "looped": false },
				{ "op": "stop-sound", "key": "purring" },
			])
		);
	}

	#[test]
	fn secure_input_needs_window_focus_and_a_password_field_or_the_app() {
		let mut session = Session::<Desk>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("secure", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let secure = |session: &mut Session<Desk>| {
			session.control("system").0.expect("system").expect("json")["secure_input"].clone()
		};
		assert_eq!(secure(&mut session), json!(false));

		let ui = &mut session.app().ui;
		let field = ui.create(stencil_ui::Tag::Input);
		ui.set_attr(field, "type", "password");
		let body = ui.body();
		ui.append(body, field);
		ui.focus(field);
		assert_eq!(secure(&mut session), json!(true), "focused password field");
		session
			.control("window-focus off")
			.0
			.expect("blurs the window");
		assert_eq!(secure(&mut session), json!(false), "window not focused");
		session
			.control("window-focus on")
			.0
			.expect("focuses the window");
		assert_eq!(secure(&mut session), json!(true));

		session.app().ui.blur();
		assert_eq!(secure(&mut session), json!(false), "no password field focused");
		session.app().system.set_secure_input(true);
		assert_eq!(secure(&mut session), json!(true), "the app asks");
		session
			.control("window-focus off")
			.0
			.expect("blurs the window");
		assert_eq!(secure(&mut session), json!(false), "the app's wish waits for focus");
	}

	/// A document that shares, registers its associations and keeps a
	/// secret from buttons, logging its boot arguments and system events.
	struct Launcher {
		/// The UI.
		ui:      Ui<Self>,
		/// Its system integration.
		system:  crate::System,
		/// Its secure storage, taken at boot.
		secrets: crate::Secrets,
		/// The arguments it booted from.
		args:    Vec<String>,
		/// System events as they arrive.
		events:  Vec<SystemEvent>,
	}

	impl HasUi for Launcher {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Launcher {
		fn system(&mut self) -> Option<&mut crate::System> {
			Some(&mut self.system)
		}

		fn system_event(&mut self, event: &SystemEvent) {
			self.events.push(event.clone());
		}
	}

	impl App for Launcher {
		type World = NoWorld<Self>;

		const NAME: &'static str = "launcher";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(args: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			ui.add_sheet("launcher.css", "div{height:50px}");
			let body = ui.body();
			let mut div = |class: &str| {
				let node = ui.create(stencil_ui::Tag::Div);
				ui.append(body, node);
				ui.add_class(node, class);
				node
			};
			let (share, register, keep) = (div("share"), div("register"), div("keep"));
			ui.on(share, EventKind::Click, |app: &mut Self, _| {
				let data = platform::ShareData {
					text: Some("hello".to_owned()),
					urls: vec!["https://stencil.so".to_owned()],
					..Default::default()
				};
				let anchor = platform::Rect { x: 1.0, y: 2.0, width: 3.0, height: 4.0 };
				app.system.share(data, anchor);
			});
			ui.on(register, EventKind::Click, |app: &mut Self, _| {
				app.system.register_associations();
				app.system.is_default_for_scheme("launcher");
			});
			ui.on(keep, EventKind::Click, |app: &mut Self, _| {
				app.secrets
					.set("token", b"s3cret")
					.expect("the headless store takes it");
			});
			Ok(Self {
				ui,
				system: crate::System::default(),
				secrets: crate::secrets(),
				args: args.to_vec(),
				events: Vec::new(),
			})
		}
	}

	/// A [`Launcher`] session started from `args`, its first scenario open.
	fn launcher(args: &[&str]) -> Session<Launcher> {
		let args = args.iter().map(|arg| (*arg).to_owned()).collect();
		let mut session = Session::<Launcher>::new(args).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("launch", PathBuf::new(), viewport, false, "")
			.expect("boots");
		session
	}

	#[test]
	fn launch_opens_arrive_after_boot_and_second_launches_split_theirs() {
		let mut session =
			launcher(&["--open-url", "launcher://a", "--flag", "--open-file=/tmp/x.txt", "rest"]);
		assert_eq!(session.app().args, ["--flag", "rest"]);
		assert_eq!(session.app().events, [
			SystemEvent::OpenUrl("launcher://a".to_owned()),
			SystemEvent::OpenFiles(vec!["/tmp/x.txt".into()]),
		]);

		session.app().events.clear();
		session
			.control("second-instance --open-url launcher://b tail")
			.0
			.expect("delivered");
		let cwd = std::env::current_dir().unwrap_or_default();
		assert_eq!(session.app().events, [
			SystemEvent::SecondInstance { args: vec!["tail".to_owned()], cwd },
			SystemEvent::OpenUrl("launcher://b".to_owned()),
		]);
	}

	#[test]
	fn share_finish_answers_the_shown_share() {
		let mut session = launcher(&[]);
		let mut run = |line: &str| session.control(line).0;
		assert_eq!(run("share-finish"), Err("share-finish: no share UI is shown".to_owned()));
		run("click .share").expect("shares");
		let system = run("system").expect("system").expect("json");
		assert_eq!(system["share"]["text"], json!("hello"));
		assert_eq!(system["share"]["urls"], json!(["https://stencil.so"]));
		assert_eq!(system["share"]["anchor"], json!([1.0, 2.0, 3.0, 4.0]));
		run("share-finish com.apple.share.Mail.compose").expect("finishes");
		assert_eq!(run("system").expect("system").expect("json")["share"], Value::Null);
		assert_eq!(run("share-finish cancel"), Err("share-finish: no share UI is shown".to_owned()));
		drop(run);
		assert_eq!(session.app().events, [SystemEvent::ShareFinished(Some(
			"com.apple.share.Mail.compose".to_owned()
		))]);
	}

	#[test]
	fn headless_secrets_stay_in_memory_per_boot() {
		let mut session = launcher(&[]);
		session.control("click .keep").0.expect("keeps a secret");
		let system = session.control("system").0.expect("system").expect("json");
		assert_eq!(system["secrets"], json!(["token"]), "account names only");
		let secrets = session.app().secrets.clone();
		assert_eq!(secrets.get("token"), Ok(Some(b"s3cret".to_vec())));
		let cipher = secrets.encrypt(b"plain").expect("encrypts");
		assert_ne!(cipher, b"plain");
		assert_eq!(secrets.decrypt(&cipher), Ok(b"plain".to_vec()));
		assert!(secrets.decrypt(b"plain").is_err(), "foreign ciphertext is refused");
		assert_eq!(secrets.delete("token"), Ok(true));
		assert_eq!(secrets.get("token"), Ok(None));

		secrets.set("left", b"over").expect("stores");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("again", PathBuf::new(), viewport, false, "")
			.expect("boots again");
		assert_eq!(session.app().secrets.get("left"), Ok(None), "every boot starts empty");
		let system = session.control("system").0.expect("system").expect("json");
		assert_eq!(system["secrets"], json!([]));
	}

	#[test]
	fn headless_registration_only_flips_the_recorded_state() {
		let _ = crate::set_associations(platform::Associations {
			schemes:    vec![platform::UrlScheme {
				scheme: "launcher".to_owned(),
				name:   "Launcher link".to_owned(),
			}],
			file_types: Vec::new(),
			folders:    false,
			terminal:   false,
		});
		let mut session = launcher(&[]);
		session.control("click .register").0.expect("registers");
		let system = session.control("system").0.expect("system").expect("json");
		assert_eq!(system["associations"]["registered"], json!(true));
		assert_eq!(session.app().events, [
			SystemEvent::Associations { registered: true },
			SystemEvent::DefaultForScheme { scheme: "launcher".to_owned(), default: true },
		]);
	}

	/// Two titled toolbar buttons on the kit.
	struct Tools {
		/// The UI.
		ui: Ui<Self>,
	}

	impl HasUi for Tools {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Tools {}

	impl App for Tools {
		type World = NoWorld<Self>;

		const NAME: &'static str = "tools";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			stencil_kit::install(&mut ui);
			let body = ui.body();
			for (class, title, left) in [("a", "New branch  ⌘B", 40), ("b", "Undo  ⌘Z", 80)] {
				let button = ui.create(stencil_ui::Tag::Button);
				ui.add_class(button, class);
				ui.set_attr(button, "title", title);
				let style = InlineStyle::from("position:absolute;top:20px;width:28px;height:28px");
				ui.set_style(button, style.with(P::Left, left));
				ui.append(body, button);
			}
			Ok(Self { ui })
		}
	}

	/// The tooltip overlay's keycaps (`None` while none shows).
	fn shown_keys(session: &mut Session<Tools>) -> Option<Vec<String>> {
		let doc: &mut stencil_ui::Document = session.app().ui();
		let body = doc.body();
		let tip = doc
			.children(body)
			.iter()
			.copied()
			.find(|&n| doc.has_class(n, "tooltip"))?;
		let caps = dump::query(doc, ".tooltip .kbd").expect("selector");
		assert!(caps.iter().all(|&c| doc.ancestors(c).any(|a| a == tip)));
		Some(caps.iter().map(|&c| doc.text_content(c)).collect())
	}

	/// A kit chrome label over a kit content region (`.xp-scroll`).
	struct Copyable {
		/// The UI.
		ui: Ui<Self>,
	}

	impl HasUi for Copyable {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Copyable {}

	impl App for Copyable {
		type World = NoWorld<Self>;

		const NAME: &'static str = "copyable";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			stencil_kit::install(&mut ui);
			let body = ui.body();
			for (class, top) in [("nav-row", 20), ("xp-scroll", 80)] {
				let el = ui.create(stencil_ui::Tag::Div);
				ui.add_class(el, class);
				let style = InlineStyle::from("position:absolute;left:20px;width:300px;height:30px");
				ui.set_style(el, style.with(P::Top, top));
				ui.append_text(el, "Some words to copy");
				ui.append(body, el);
			}
			Ok(Self { ui })
		}
	}

	#[test]
	fn chrome_text_does_not_select_but_content_regions_do() {
		let mut session = Session::<Copyable>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 200.0, scale: 1.0 };
		session
			.open("copy", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let drag = |session: &mut Session<Copyable>, y: u32| {
			for line in [format!("down 24 {y}"), format!("move 200 {y}"), format!("up 200 {y}")] {
				session.control(&line).0.expect(&line);
			}
			let doc: &stencil_ui::Document = session.app().ui();
			stencil_ui::input::selection_text(doc)
		};
		assert_eq!(drag(&mut session, 34), "", "a label drag selects nothing");
		assert!(!drag(&mut session, 94).is_empty(), "a content drag selects its text");
	}

	#[test]
	fn tooltips_show_after_a_rest_switch_warm_and_hide_on_press() {
		let mut session = Session::<Tools>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("tips", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let run = |session: &mut Session<Tools>, line: &str| {
			session.control(line).0.expect(line);
		};

		run(&mut session, "hover .a");
		run(&mut session, "wait 400");
		assert_eq!(shown_keys(&mut session), None, "still resting");
		run(&mut session, "wait 200");
		assert_eq!(shown_keys(&mut session), Some(vec!["⌘".to_owned(), "B".to_owned()]));

		run(&mut session, "hover .b");
		run(&mut session, "wait 16");
		assert_eq!(shown_keys(&mut session), Some(vec!["⌘".to_owned(), "Z".to_owned()]), "warm");

		run(&mut session, "click .b");
		run(&mut session, "wait 1000");
		assert_eq!(shown_keys(&mut session), None, "a press dismisses it");
	}

	/// A document that copies its own clipboard flavor beside text and pastes
	/// raw flavors itself, logging what each paste read.
	struct Clipper {
		/// The UI.
		ui:     Ui<Self>,
		/// Its system integration.
		system: crate::System,
		/// One line per paste: the types present, then each flavor read.
		log:    Vec<String>,
	}

	impl HasUi for Clipper {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Clipper {
		fn system(&mut self) -> Option<&mut crate::System> {
			Some(&mut self.system)
		}

		fn paste(&mut self, clipboard: &dyn crate::Clipboard) -> bool {
			let read = clipboard.flavors(&["com.example.board", "com.apple.drawing"]);
			let flavors: Vec<String> = read
				.iter()
				.map(|(kind, bytes)| format!("{kind}={}", String::from_utf8_lossy(bytes)))
				.collect();
			let text = clipboard.data().text.unwrap_or_default();
			self
				.log
				.push(format!("{:?} {} text={text}", clipboard.types(), flavors.join(" ")));
			!read.is_empty()
		}
	}

	impl App for Clipper {
		type World = NoWorld<Self>;

		const NAME: &'static str = "clipper";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			ui.add_sheet("clipper.css", "div{height:50px}");
			let body = ui.body();
			let copy = ui.create(stencil_ui::Tag::Div);
			ui.append(body, copy);
			ui.add_class(copy, "copy");
			ui.on(copy, EventKind::Click, |doc: &mut Self, _| {
				doc.system.set_clipboard(ClipboardData {
					text: Some("2 shapes".to_owned()),
					custom: vec![("com.example.board".to_owned(), b"{\"shapes\":2}".to_vec())],
					..ClipboardData::default()
				});
			});
			Ok(Self { ui, system: crate::System::default(), log: Vec::new() })
		}
	}

	#[test]
	fn the_headless_clipboard_keeps_raw_flavors_for_the_documents_paste() {
		let mut session = Session::<Clipper>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("clipboard", PathBuf::new(), viewport, false, "")
			.expect("boots");
		let run = |session: &mut Session<Clipper>, line: &str| session.control(line).0.expect(line);
		run(&mut session, "click .copy");
		run(&mut session, "wait 1");
		run(&mut session, "key Meta+v");
		let drawing =
			std::env::temp_dir().join(format!("stencil-drawing-{}.bin", std::process::id()));
		fs::write(&drawing, b"pk").expect("writes the fixture");
		let line = format!("clipboard text hi flavor com.apple.drawing {}", drawing.display());
		run(&mut session, &line);
		run(&mut session, "key Meta+v");
		run(&mut session, "clipboard clear");
		run(&mut session, "key Meta+v");
		fs::remove_file(&drawing).expect("removes the fixture");
		assert_eq!(session.app().log, [
			r#"["com.example.board"] com.example.board={"shapes":2} text=2 shapes"#,
			r#"["com.apple.drawing"] com.apple.drawing=pk text=hi"#,
			"[]  text=",
		]);
	}

	/// A button counting its clicks, a box whose opacity transitions over a
	/// second once the button is clicked, and a button toggling the
	/// devtools as an app's own key binding would.
	struct Lab {
		/// The UI.
		ui:     Ui<Self>,
		/// Its system integration.
		system: crate::System,
		/// Clicks the button heard.
		clicks: u32,
		/// The button.
		go:     NodeId,
		/// The fading box.
		fade:   NodeId,
	}

	impl HasUi for Lab {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Lab {
		fn system(&mut self) -> Option<&mut crate::System> {
			Some(&mut self.system)
		}
	}

	impl App for Lab {
		type World = NoWorld<Self>;

		const NAME: &'static str = "lab";

		fn window() -> platform::WindowOptions {
			platform::WindowOptions::default()
		}

		fn boot(_: &[String], _: Mode) -> Result<Self, String> {
			let mut ui = Ui::new();
			ui.add_sheet(
				"lab.css",
				".go{position:absolute;left:10px;top:10px;width:100px;height:40px}.fade{position:\
				 absolute;left:10px;top:80px;width:100px;height:40px;opacity:0;transition:opacity \
				 1000ms linear}.fade.on{opacity:1}",
			);
			let body = ui.body();
			let go = ui.create(stencil_ui::Tag::Div);
			ui.add_class(go, "go");
			ui.append(body, go);
			let fade = ui.create(stencil_ui::Tag::Div);
			ui.add_class(fade, "fade");
			ui.append(body, fade);
			ui.on(go, EventKind::Click, |lab: &mut Self, _| {
				lab.clicks += 1;
				let fade = lab.fade;
				lab.ui.add_class(fade, "on");
			});
			let tools = ui.create(stencil_ui::Tag::Div);
			ui.add_class(tools, "tools");
			ui.set_style(tools, "position:absolute;left:10px;top:150px;width:40px;height:20px");
			ui.append(body, tools);
			ui.on(tools, EventKind::Click, |lab: &mut Self, _| lab.system.toggle_devtools());
			Ok(Self { ui, system: crate::System::default(), clicks: 0, go, fade })
		}
	}

	/// A session of [`Lab`] writing shots to `out`.
	fn lab(out: &Path) -> Session<Lab> {
		let mut session = Session::<Lab>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("lab", out.to_owned(), viewport, false, "")
			.expect("boots");
		session
	}

	/// Presses the devtools' picker button.
	const PICK: &str = "click \"[aria-label='Select an element to inspect']\"";

	/// Elements of the devtools' overlay in the main document.
	fn overlay(session: &mut Session<Lab>) -> usize {
		let doc = session.app.doc();
		doc.query_all("[data-devtools]").expect("selector").len()
	}

	#[test]
	fn devtools_open_as_a_document_and_close_leaving_the_app_as_it_was() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);

		run(&mut session, "devtools");
		assert_eq!(session.names(), "main, devtools");
		run(&mut session, "target devtools");
		let shot = run(&mut session, "shot devtools").expect("shot json");
		let png = PathBuf::from(shot["png"].as_str().expect("png path"));
		assert!(png.is_file(), "the devtools document renders");
		// Picking highlights the element under the pointer in the app.
		run(&mut session, PICK);
		run(&mut session, "target main");
		run(&mut session, "hover .go");
		run(&mut session, "wait 50");
		assert!(overlay(&mut session) > 0, "the hovered element is highlighted");

		run(&mut session, "devtools close");
		assert_eq!(session.names(), "main");
		assert_eq!(overlay(&mut session), 0, "the overlay left with the devtools");
		assert!(session.control("target devtools").0.is_err());
	}

	#[test]
	fn an_apps_own_devtools_binding_opens_and_closes_them() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);

		run(&mut session, "click .tools");
		assert_eq!(session.names(), "main, devtools");
		run(&mut session, "click .tools");
		assert_eq!(session.names(), "main");
		assert_eq!(overlay(&mut session), 0);
	}

	#[test]
	fn a_click_while_picking_selects_the_element_instead_of_reaching_the_app() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);

		run(&mut session, "devtools");
		run(&mut session, "target devtools");
		run(&mut session, PICK);
		run(&mut session, "target main");
		run(&mut session, "click .go");
		let go = session.app.go;
		assert_eq!(session.app.clicks, 0, "the app never saw the picking click");
		let selected = session.devtools.as_ref().and_then(Inspector::selected);
		assert_eq!(selected, Some(go));

		run(&mut session, "click .go");
		assert_eq!(session.app.clicks, 1, "picking ended with the pick");
	}

	#[test]
	fn the_devtools_clock_rate_slows_transitions() {
		let opacity_after = |rate: f64| {
			let out = tempfile::tempdir().expect("a temp dir");
			let mut session = lab(out.path());
			SessionTarget { session: &mut session }.clock(Clock::Run { rate });
			let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);
			run(&mut session, "click .go");
			run(&mut session, "wait 400");
			let fade = session.app.fade;
			let opacity = session
				.app
				.doc()
				.node(fade)
				.style
				.computed
				.number(P::Opacity);
			opacity.expect("an opacity")
		};
		let (normal, slow) = (opacity_after(1.0), opacity_after(0.25));
		assert!((0.3..0.5).contains(&normal), "400 of 1000 ms at full speed: {normal}");
		assert!((0.05..0.15).contains(&slow), "100 of 1000 ms at a quarter: {slow}");
	}

	#[test]
	fn emulated_media_override_the_system_until_released() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let reduced = |session: &mut Session<Lab>| session.app.doc().reduced_motion;
		session
			.control("reduce-motion on")
			.0
			.expect("reduce-motion");
		assert!(reduced(&mut session));
		let off = Media { reduce_motion: Some(false), ..Media::default() };
		SessionTarget { session: &mut session }.emulate(&off);
		assert!(!reduced(&mut session), "the override wins");
		session
			.control("reduce-motion on")
			.0
			.expect("reduce-motion");
		assert!(!reduced(&mut session), "and outlives system changes");
		SessionTarget { session: &mut session }.emulate(&Media::default());
		assert!(reduced(&mut session), "the system's setting is back");
	}
}
