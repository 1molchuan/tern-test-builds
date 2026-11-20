//! Offscreen session: a [`Harness`] app and its companion documents on a GPU
//! without a window, driven by scenario and control commands on a virtual
//! clock.
//!
//! Time only moves on `wait`, settles and the harness's implicit waits (page
//! load plus 900 ms after boot, 300 ms after a mid-scenario `size`, 12 ms per
//! typed key), in 120 Hz frames that advance every document and tick its
//! app when there is work, like a real display. Background work (workers
//! waking the app) is applied between frames. A command waiting for it
//! ([`Settle::Until`], [`Awaiting::Work`]) holds virtual time still
//! meanwhile, still drawing frames as results land, so how long the work
//! takes in real time never shows in a shot and the same script shoots the
//! same pixels; a recording films such a wait at its real pace instead. Only
//! waits on the app's own clock ([`Awaiting::Clock`]) move it, a frame at a
//! time. Work a frame's time coming due starts off the app's UI thread (a
//! plugin's timer on its worker:
//! [`Doc::clock_work`](stencil_window::Doc::clock_work)) holds virtual time
//! at that frame the same way until it is done, so it shows at the time it
//! came due.
//! Before the app boots, the session pins the process's wall clock and random
//! seed ([`stencil_time::clock::pin`]: [`PINNED_NOW`], [`PINNED_SEED`]), so
//! every run sees the same dates and randomness, and durations the app
//! measures on its thread follow virtual time
//! ([`stencil_time::clock::set_virtual`]).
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
//! document's selected text replaces it, and a paste request (a middle
//! click in a code view or terminal, `click X Y middle`) pastes it as Edit ▸
//! Paste pastes the clipboard: the document's own paste first, else at the
//! focused caret.
//!
//! After every frame's settle the session lends each document to the app's
//! extensions with the headless clipboard
//! ([`Extension::synced`](stencil_window::Extension::synced); `stencil-system`
//! records the document's system requests there). Like a window, a session
//! splits `--open-url` / `--open-file` out of its arguments and hands them
//! to the main document's extensions as `OpenUrl` / `OpenFiles` host events
//! when each scenario opens
//! ([`Extension::host_event`](stencil_window::Extension::host_event)).
//!
//! With frame timing on ([`Session::set_perf`]), every frame the window would
//! draw is also painted and rendered offscreen exactly like a window frame,
//! and its phases are recorded ([`stencil_window::perf`]).
//!
//! The session lends itself to the main document's extensions as their
//! [`Driver`] ([`SessionDriver`]; `stencil-devtools`' `Devtools`, whose
//! `devtools` opens the companion `devtools`): it serves them after every
//! frame's update of the main document and lets them see input to the main
//! document first (the devtools' picking swallows what it takes), and they
//! run their own command words
//! ([`Extension::command`](stencil_window::Extension::command)). Their timeline
//! runs, pauses and seeks the main document's alone, and their media
//! emulation overrides the settings `appearance`, `reduce-motion`, … and
//! `window-focus` give the main document until released, when the latest
//! of those apply again. The documents they open ([`Driver::open`]) are
//! companions that sit out while their extensions are served.

use std::{
	fs,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use serde_json::{Value, json};
use stencil_platform as platform;
use stencil_thread::Wake;
use stencil_trace::{errln, outln};
use stencil_ui::{
	Document, EventKind, HasUi, HostRequest, InputEvent, Modifiers, NodeId, Pointer, PointerButton,
	Ui,
	a11y::accesskit::ActionRequest,
	gfx::{self, Gpu, Renderer},
};
use stencil_window::{
	ClipboardData, DocClock, Driver, Emulation, Extensions, FrameState, FrameTick, FrameTiming,
	GpuMemory, Lent, MAIN, Menus, Mode, Opening, Pane, Synced, SystemMedia, Timeline,
	grammar::tokenize,
	no_menus_json,
	perf::{self, Perf},
	swallowed_release,
};

use crate::{
	Awaiting, CommandError, Harness, Settle,
	capture::{Caret, capture, release_images},
	commands::{Commands, Owner},
	control::{self, Control, PerfCmd},
	dump,
	record::Recording,
	scenario::{
		self, ClickButton, ClickTarget, Command, Op, Record, ScenarioError, Step, World as _,
	},
	synth::{self, Script},
};

/// The wall clock headless sessions pin ([`stencil_time::clock`]): the
/// reference harness's fixed `Date`, 2026-09-27T12:00:00Z.
pub const PINNED_NOW: jiff::Timestamp = jiff::Timestamp::constant(1_790_510_400, 0);
/// The random seed headless sessions pin ([`stencil_time::clock::seed`]).
pub const PINNED_SEED: u64 = 7;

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
/// How long a wait for background work blocks for a result before it draws
/// a frame anyway (virtual time standing still).
const WORK_POLL: Duration = Duration::from_millis(20);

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
		Self { width: options.size.w, height: options.size.h, scale }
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
struct Slot<A: 'static> {
	/// `target` name.
	name:        &'static str,
	/// Its window's title: the accessibility tree's root name.
	title:       String,
	/// Offscreen renderer (pipelines, atlases and caches stay warm across
	/// scenarios; glyph keys are per document, so one per document).
	renderer:    Renderer,
	/// Current viewport.
	viewport:    Viewport,
	/// The app and document work due on the next display frame.
	frame_state: FrameState,
	/// Rendered without a white backdrop, keeping the alpha (vibrancy and
	/// bare windows, [`platform::WindowOptions::translucent`]).
	transparent: bool,
	/// Pointer position in viewport CSS px.
	pointer:     [f32; 2],
	/// Fingers the scenario holds on its touch screen.
	touches:     synth::Touches,
	/// The modifier keys the scenario holds down (`keydown Meta` until
	/// `keyup Meta`): its pointer and key events report them, as a host's do.
	held:        Modifiers,
	/// The app's extensions around the document
	/// ([`App::extensions`](stencil_window::App::extensions); headless, only
	/// their [`Extension::updated`](stencil_window::Extension::updated)
	/// runs).
	extensions:  Extensions<A>,
}

/// A headless app instance with its GPU, renderers and virtual clocks.
pub struct Session<A: Harness> {
	/// GPU device.
	gpu:        Gpu,
	/// Arguments the app boots from (without the launch's open requests).
	args:       Vec<String>,
	/// The launch's open requests, delivered when a scenario opens.
	opens:      Vec<platform::Event>,
	/// The app (the main document).
	app:        A,
	/// Its companion documents.
	companions: Vec<Box<dyn Pane>>,
	/// The app's command sets: which one reads a line.
	commands:   Commands,
	/// The companions the main document's extensions opened
	/// ([`Driver::open`]), by name.
	opened:     Vec<&'static str>,
	/// Those companions while their extensions are served: their slot
	/// index, driver state and document.
	parked:     Vec<(usize, Slot<A>, Box<dyn Pane>)>,
	/// The main document's extensions are being served
	/// ([`Session::serve_extensions`]).
	serving:    bool,
	/// The running extension command changed documents
	/// ([`Driver::changed`]): a frame follows it.
	changed:    bool,
	/// Driver state per document, main first.
	slots:      Vec<Slot<A>>,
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
	/// The extensions' overrides of [`Session::media`] for the main
	/// document ([`Driver::emulate`]).
	emulated:   Emulation,
	/// `battery on`: every document's endless animations sample at half the
	/// ambient rates ([`stencil_ui::anim::Pace::Saving`]).
	battery:    bool,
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
	/// [`Session::now`] of the last input: for
	/// [`stencil_window::INPUT_HOLD_MS`] after it the documents run their
	/// motion every frame, as a window's do
	/// ([`stencil_ui::anim::FramePolicy::interacting`]).
	input_at:   f64,
	/// The main document's timeline over [`Session::doc_now`]: the
	/// extensions' playback rate and pause ([`Driver::timeline`]).
	main_clock: DocClock,
	/// What the app copied, every flavor (the headless clipboard), or what
	/// the scenario's `clipboard` command put there.
	clipboard:  ClipboardData,
	/// The primary selection a document set (the headless one), which a
	/// middle click pastes.
	primary:    Option<String>,
	/// The target's host requests, drained after each input (reused).
	requests:   Vec<HostRequest>,
	/// Frames run since the documents were created.
	frames:     u64,
	/// Phase timings of the last frame / shot.
	timings:    Timings,
	/// Offscreen frame timing, when on.
	perf:       Option<Perf>,
	/// Scenario captures publish reproducible costs instead of wall time.
	shot_costs: bool,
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
	/// Steps every scenario plays first, right after its leading `size`
	/// commands ([`Session::set_prelude`]).
	prelude:    Vec<Step<A::World>>,
	/// Where every scenario's style sheets are read again from before it
	/// plays ([`Session::set_sheets`]).
	sheets:     Option<PathBuf>,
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

impl<A: Harness> Session<A> {
	/// Opens the GPU (the system's pick, under the GPU environment
	/// variables: [`stencil_window::gpu_options`]) and boots the app from
	/// `args` (not laid out yet; call [`Session::open`] before running
	/// commands).
	///
	/// # Errors
	/// A bad `STENCIL_GPU`, no GPU, or the app does not boot.
	pub fn new(args: Vec<String>) -> Result<Self, String> {
		let options =
			stencil_window::gpu_options(gfx::GpuChoice::default()).map_err(|e| e.to_string())?;
		let gpu = Gpu::with_options(options).map_err(|e| e.to_string())?;
		let launch = platform::split_launch(args);
		let cwd = std::env::current_dir().unwrap_or_default();
		let opens = stencil_window::opens(launch.urls, launch.files, &cwd);
		let args = launch.args;
		// Before boot: apps read the clock and seed while booting.
		stencil_time::clock::pin(PINNED_NOW, PINNED_SEED);
		// Durations the app measures follow virtual time from the start.
		stencil_time::clock::set_virtual(0.0);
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
			frame_state: FrameState::default(),
			pointer: [viewport.width / 2.0, viewport.height / 2.0],
			touches: synth::Touches::default(),
			held: Modifiers::default(),
			extensions: A::extensions(),
		};
		let mut session = Self {
			gpu,
			args,
			opens,
			app,
			companions: Vec::new(),
			commands: Commands::of::<A>(),
			opened: Vec::new(),
			parked: Vec::new(),
			serving: false,
			changed: false,
			slots: vec![slot],
			target: 0,
			wakes,
			wake,
			media: SystemMedia::default(),
			applied: None,
			emulated: Emulation::default(),
			battery: false,
			scenario: String::new(),
			out_dir: PathBuf::new(),
			suffix: "",
			now: 0.0,
			doc_now: 0.0,
			frozen: false,
			input_at: f64::NEG_INFINITY,
			main_clock: DocClock::default(),
			clipboard: ClipboardData::default(),
			primary: None,
			requests: Vec::new(),
			frames: 0,
			timings: Timings::default(),
			perf: None,
			shot_costs: false,
			wants: true,
			idle_at: None,
			idle_more: false,
			input_ms: 0.0,
			input_cpu: 0.0,
			recording: None,
			prelude: Vec::new(),
			sheets: None,
		};
		session.attach();
		Ok(session)
	}

	/// Makes scenario source `source` (from `file`, for errors) play at the
	/// start of every scenario this session runs, after its leading `size`
	/// commands: a device to emulate (`<app> audit --prelude`).
	///
	/// # Errors
	/// A line does not read.
	pub fn set_prelude(&mut self, source: &str, file: &str) -> Result<(), ScenarioError> {
		self.prelude = scenario::parse::<A::World>(&self.commands, source, file)?;
		Ok(())
	}

	/// Makes every scenario this session runs read its app document's style
	/// sheets again before it plays, each compiled sheet's file looked up
	/// from `dir` and its parents as `css reload DIR` does on a control
	/// endpoint: CSS edited after the build is shot without a rebuild
	/// (`<app> shot --css`). Sheets with no file there keep their compiled
	/// text, as do documents opened later (`DevTools`).
	pub fn set_sheets(&mut self, dir: PathBuf) {
		self.sheets = Some(dir);
	}

	/// Wires the documents to the wake channel and adopts the app's
	/// companions (keeping renderers of documents that already had one).
	fn attach(&mut self) {
		let wake = Wake::Channel(self.wake.clone());
		Pane::gpu_opened(&mut self.app, &self.gpu.info);
		Pane::waker(&mut self.app, wake.clone());
		self.companions.clear();
		self.slots.truncate(1);
		// What the extensions opened went with the old document.
		self.opened.clear();
		// A rebooted app has a new document.
		self.slots[0].extensions = A::extensions();
		for c in self.app.companions() {
			let mut doc = c.doc;
			doc.gpu_opened(&self.gpu.info);
			doc.waker(wake.clone());
			let viewport = Viewport::of(&c.options, self.slots[0].viewport.scale);
			self.slots.push(Slot {
				name: c.name,
				transparent: c.options.translucent(),
				title: c.options.title,
				renderer: Renderer::new(&self.gpu),
				viewport,
				frame_state: FrameState::default(),
				pointer: [viewport.width / 2.0, viewport.height / 2.0],
				touches: synth::Touches::default(),
				held: Modifiers::default(),
				extensions: A::extensions(),
			});
			self.companions.push(doc);
		}
		self.apply_pace();
	}

	/// The pace a window would set: half rates on battery, every frame while
	/// the timeline stands still.
	const fn pace(&self) -> stencil_ui::anim::Pace {
		stencil_ui::anim::Pace::of(self.battery, self.frozen)
	}

	/// Whether input came moments ago ([`Session::input_at`]).
	fn interacting(&self) -> bool {
		self.now - self.input_at < stencil_window::INPUT_HOLD_MS
	}

	/// Has every document (the parked ones too) sample its animations at the
	/// session's pace ([`Session::pace`]), every frame for a moment after
	/// input ([`Session::input_at`]).
	fn apply_pace(&mut self) {
		let (pace, interacting) = (self.pace(), self.interacting());
		let docs = std::iter::once(Pane::doc(&mut self.app))
			.chain(self.companions.iter_mut().map(|c| c.doc()))
			.chain(self.parked.iter_mut().map(|(_, _, c)| c.doc()));
		for doc in docs {
			set_pace(doc, pace, interacting);
		}
	}

	/// [`Pane::update`] of document `i` to `now`, then its extensions
	/// ([`Extension::updated`](stencil_window::Extension::updated)). A requested
	/// screen transition or screenshot captures its
	/// frame here, as the window's next paint would (headless frames do not
	/// paint otherwise), and so do requested fragment recordings unless
	/// `drawn`: a timed frame drawing the document right after records them
	/// there, as the window does. Returns whether another frame is needed.
	fn update_pane(&mut self, i: usize, now: f64, drawn: bool, tick: Option<FrameTick>) -> bool {
		let (pane, slot, gpu) = self.parts(i);
		let more = if let Some(tick) = tick {
			pane.finish_frame(&mut slot.frame_state, now, tick).more
		} else {
			slot.frame_state.invalidate();
			pane.update(now)
		};
		let doc = pane.doc();
		if doc.capture_pending() || (!drawn && doc.fragment_record_pending()) {
			doc.scene(gpu, &mut slot.renderer);
		}
		let changed = slot.extensions.updated(pane.doc());
		if changed {
			slot.frame_state.invalidate();
		}
		changed || more
	}

	/// Selects the app work for document `i`, before its layout update.
	fn tick_pane(&mut self, i: usize, doc_now: f64) -> FrameTick {
		let now = self.now;
		let (pane, slot, _) = self.parts(i);
		pane.begin_frame(&mut slot.frame_state, now, doc_now)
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
	fn parts(&mut self, i: usize) -> (&mut dyn Pane, &mut Slot<A>, &Gpu) {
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
		let traces = self.perf.as_ref().is_some_and(Perf::traces_nodes);
		let doc = self.app.doc();
		doc.take_flush_times();
		doc.set_work_trace(traces);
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
		// The next app boots at virtual time 0, as `now` restarts below.
		stencil_time::clock::set_virtual(0.0);
		if self.frames > 0 {
			for i in 0..self.slots.len() {
				let (pane, slot, _) = self.parts(i);
				release_images(pane.doc(), &mut slot.renderer);
				// The new document's font system and node ids reuse glyph and
				// layer cache keys the old one minted.
				slot.renderer.reset_caches();
			}
			self.app = A::boot(&self.args, Mode::Headless)?;
			self.attach();
		}
		name.clone_into(&mut self.scenario);
		self.out_dir = out_dir;
		self.suffix = suffix;
		self.now = 0.0;
		self.doc_now = 0.0;
		self.frozen = false;
		self.shot_costs = false;
		self.input_at = f64::NEG_INFINITY;
		self.main_clock = DocClock::default();
		self.clipboard = ClipboardData::default();
		self.primary = None;
		self.frames = 0;
		self.target = 0;
		self.media = SystemMedia { dark, ..SystemMedia::default() };
		self.emulated = Emulation::default();
		self.applied = None;
		self.battery = false;
		self.apply_pace();
		self.push_media();
		let scale = viewport.scale;
		self.set_viewport(0, viewport);
		for i in 0..self.slots.len() {
			let v = self.slots[i].viewport;
			self.set_viewport(i, Viewport { scale, ..v });
			self.slots[i].pointer = [v.width / 2.0, v.height / 2.0];
			self.slots[i].touches = synth::Touches::default();
			if i > 0 {
				let system = self.media.preferences();
				self.pane(i).preferences(system, None);
			}
		}
		for open in self.opens.clone() {
			let doc = Lent::new(&mut self.app);
			if self.slots[0].extensions.host_event(None, doc, open).is_ok() {
				self.wants = true;
				self.frame();
			}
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
			Command::Extension { set, line } => {
				self.extension_command(set, line).map_err(ExecError::Failed)
			},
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
			Op::EstimateFrameCosts => {
				if !self.shot_costs && self.perf.is_none() {
					self.app.doc().take_flush_times();
				}
				self.shot_costs = true;
			},
			Op::Move { x, y } => self.move_to([*x, *y], MOVE_STEPS, self.held()),
			Op::Down(at) | Op::Up(at) => {
				let mods = self.held();
				if let Some(at) = at {
					self.move_to(*at, 1, mods);
				}
				let [x, y] = self.slots[self.target].pointer;
				let (button, pointer) = (PointerButton::Primary, Pointer::MOUSE);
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
				let mods = synth::with_held(opts.mods, self.held());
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
				self.move_to(at, 1, self.held());
			},
			Op::Wheel { dx, dy, opts } => {
				let [x, y] = self.slots[self.target].pointer;
				let mods = synth::with_held(opts.mods, self.held());
				self.input(InputEvent::PointerMove { x, y, pointer: Pointer::MOUSE, mods });
				self.input(InputEvent::Wheel {
					x,
					y,
					dx: *dx,
					dy: *dy,
					precise: !opts.lines,
					phase: opts.phase,
					momentum: opts.momentum,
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
				let distance = self.target().doc().host_config().tuning.swipe.distance;
				self.play(synth::finger_swipe(pos, *direction, *to, distance, *hold));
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
				let held = &mut self.slots[self.target].held;
				let event = synth::key_event(combo, matches!(op, Op::KeyDown(_)), held)?;
				self.platform(event);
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
			Op::SelectText { anchor, focus } => {
				self.platform(platform::Event::SelectText { anchor: *anchor, focus: *focus });
				self.frame();
			},
			Op::WindowFocus(on) => {
				if self.target == 0 {
					self.media.focused = *on;
				}
				// An extension holds the main document's focus where it set it.
				if self.target != 0 || self.emulated.focused.is_none() {
					self.platform(platform::Event::WindowFocus(*on));
				}
				self.frame();
			},
			Op::Appearance(dark) => self.set_media(|m| m.dark = *dark),
			Op::ReduceMotion(on) => self.set_media(|m| m.reduce_motion = *on),
			Op::Battery(on) => {
				self.battery = *on;
				self.apply_pace();
				self.wants = true;
				self.frame();
			},
			#[cfg(feature = "reduce-transparency")]
			Op::ReduceTransparency(on) => self.set_media(|m| m.reduce_transparency = *on),
			Op::IncreaseContrast(on) => self.set_media(|m| m.increase_contrast = *on),
			Op::DifferentiateWithoutColor(on) => {
				self.set_media(|m| m.differentiate_without_color = *on);
			},
			Op::FreezeAnims => {
				self.frozen = true;
				self.apply_pace();
			},
			Op::Thaw => self.thaw(),
			Op::MotionAt(ms) => {
				self.frozen = true;
				self.apply_pace();
				self.poll_wakes();
				for i in 0..self.slots.len() {
					self.pane(i).doc().seek_animations(*ms);
				}
				self.wants = true;
				self.frame();
			},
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
				if self.target().doc().input().drag_out().is_none() {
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
			Op::Clipboard(fill) => self.clipboard = fill.data()?,
		}
		Ok(None)
	}

	/// `drop`: a system drag carrying `written` (its files as the app hands
	/// them out: [`scenario::World::dropped_file`]) enters the target document
	/// at `target`, moves over it and drops with the operation it chose (the
	/// result, `{"at":[x,y],"op":…}`; `hold`: stays over it, `"held":true`);
	/// fails when it was rejected (the drag then leaves).
	fn drop_at(
		&mut self,
		target: &ClickTarget,
		written: &platform::DragData,
		only: Option<platform::DropOp>,
		hold: bool,
	) -> Result<Value, String> {
		let mut carried = written.clone();
		for file in &mut carried.files {
			*file = <A::World as scenario::World>::dropped_file(&mut self.app, file);
		}
		let data = &carried;
		let at = match target {
			ClickTarget::At(at) => *at,
			ClickTarget::Selector(selector) => dump::center_of(self.target().doc(), selector)?,
		};
		let pos = platform::Point::new(at[0], at[1]);
		for event in synth::drag_in(pos, data, only) {
			self.platform(event);
		}
		let answer = self.target().doc().input().drop_operation();
		let Some(op) = answer else {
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

	/// Opens and closes the documents' requested context menus, then lends
	/// each document to its extensions with the headless clipboard
	/// ([`Extension::synced`](stencil_window::Extension::synced)).
	fn settle_menus(&mut self) {
		for i in 0..self.slots.len() {
			let pane = self.pane(i);
			if pane.menus().is_some_and(Menus::settle) {
				popup_closed(pane);
				self.slots[i].frame_state.invalidate();
				self.wants = true;
			}
			let mut extensions = std::mem::take(&mut self.slots[i].extensions);
			if extensions.synced(&mut self.synced(i)) {
				self.slots[i].frame_state.invalidate();
				self.wants = true;
			}
			self.slots[i].extensions = extensions;
		}
	}

	/// Document `i` with its title and the headless clipboard, as an
	/// extension's [`Extension::synced`](stencil_window::Extension::synced) gets
	/// them.
	fn synced(&mut self, i: usize) -> Synced<'_> {
		let doc = if i == 0 {
			Lent::new(&mut self.app)
		} else {
			self.companions[i - 1].lent()
		};
		Synced {
			host: None,
			doc,
			title: &mut self.slots[i].title,
			clipboard: Some(&mut self.clipboard),
		}
	}

	/// Opens `opening` (an extension's document) as a companion of the main
	/// document.
	fn open_companion(&mut self, opening: Opening) {
		let (name, options, mut doc) = opening.into_pane();
		let viewport = Viewport::of(&options, self.slots[0].viewport.scale);
		doc.gpu_opened(&self.gpu.info);
		doc.waker(Wake::Channel(self.wake.clone()));
		doc.preferences(self.media.preferences(), None);
		set_pace(doc.doc(), self.pace(), self.interacting());
		self.slots.push(Slot {
			name,
			title: options.title,
			renderer: Renderer::new(&self.gpu),
			viewport,
			frame_state: FrameState::default(),
			transparent: false,
			pointer: [viewport.width / 2.0, viewport.height / 2.0],
			touches: synth::Touches::default(),
			held: Modifiers::default(),
			extensions: A::extensions(),
		});
		self.companions.push(doc);
		self.opened.push(name);
		self.wants = true;
		// Its first frames show it; while the extensions are served, the
		// frame serving them goes on to update it.
		if !self.serving {
			self.frame();
			self.frame();
		}
	}

	/// Closes the companion `name` an extension opened, parked or not.
	fn close_companion(&mut self, name: &'static str) {
		let Some(at) = self.opened.iter().position(|n| *n == name) else {
			return;
		};
		self.opened.remove(at);
		if let Some(p) = self
			.parked
			.iter()
			.position(|(_, slot, _)| slot.name == name)
		{
			let (_, mut slot, mut pane) = self.parked.remove(p);
			release_images(pane.doc(), &mut slot.renderer);
		} else if let Some(i) = self.slots.iter().position(|s| s.name == name) {
			let (pane, slot, _) = self.parts(i);
			release_images(pane.doc(), &mut slot.renderer);
			self.slots.remove(i);
			self.companions.remove(i - 1);
			if self.target >= i {
				self.target = 0;
			}
		}
		self.wants = true;
		if !self.serving {
			self.frame();
		}
	}

	/// Lends the session to `hook` of each of the main document's
	/// extensions in turn, until one returns `true` (when `first`) or
	/// through all of them: whether any returned `true`.
	fn lend(
		&mut self,
		first: bool,
		mut hook: impl FnMut(&mut dyn stencil_window::Extension<A>, &mut dyn Driver) -> bool,
	) -> bool {
		let mut any = false;
		for i in 0..self.slots[0].extensions.len() {
			let mut extension = self.slots[0].extensions.take(i);
			any |= hook(&mut *extension, &mut SessionDriver { session: self });
			self.slots[0].extensions.put(i, extension);
			if any && first {
				break;
			}
		}
		any
	}

	/// Serves the main document's extensions ([`Extension::serve`], after
	/// its update). Returns whether one changed the main document (the
	/// frame then updates it again).
	///
	/// Commands they run advance the session while they hold their state
	/// (the devtools' agent, its link): the companions they opened sit out
	/// meanwhile.
	///
	/// [`Extension::serve`]: stencil_window::Extension::serve
	fn serve_extensions(&mut self) -> bool {
		// The frames commands they run take serve none of them again.
		if self.serving || self.slots[0].extensions.is_empty() {
			return false;
		}
		self.serving = true;
		let target = self.target;
		for name in self.opened.clone() {
			if let Some(i) = self.slots.iter().position(|s| s.name == name) {
				let pane = self.companions.remove(i - 1);
				let slot = self.slots.remove(i);
				self.parked.push((i, slot, pane));
			}
		}
		let changed = self.lend(false, |extension, driver| extension.serve(driver));
		// Back in their places, the last one out first in.
		while let Some((i, slot, pane)) = self.parked.pop() {
			let i = i.min(self.slots.len());
			self.slots.insert(i, slot);
			self.companions.insert(i - 1, pane);
		}
		self.target = target.min(self.slots.len() - 1);
		self.serving = false;
		changed
	}

	/// Shows `event`, about to reach the main document, to its extensions
	/// first ([`Extension::intercept`](stencil_window::Extension::intercept)):
	/// whether one took it.
	fn intercept_extensions(&mut self, event: &InputEvent) -> bool {
		self.lend(true, |extension, driver| extension.intercept(driver, event))
	}

	/// Runs `line`, a command of the main document's extension whose set is
	/// `set` ([`Extension::command`](stencil_window::Extension::command)).
	fn extension_command(&mut self, set: &str, line: &str) -> Result<Option<Value>, String> {
		let tokens = tokenize(line)?;
		let Some(i) = self.slots[0].extensions.find(set) else {
			return Err(format!("no extension runs `{set}` here"));
		};
		let mut extension = self.slots[0].extensions.take(i);
		self.changed = false;
		let result = extension.command(&mut SessionDriver { session: self }, line, &tokens);
		if !matches!(result, Ok(None)) || !extension.awaits() {
			self.slots[0].extensions.put(i, extension);
			// What it handed the documents shows, its own hooks back in place.
			if std::mem::take(&mut self.changed) {
				self.frame();
			}
			return result;
		}
		// Its reply comes later: once the command's frame went by.
		self.frame();
		let reply = extension.reply(&mut SessionDriver { session: self });
		self.slots[0].extensions.put(i, extension);
		let head = tokens.first().map_or("", |t| t.text.as_str());
		reply.unwrap_or_else(|| Err(format!("{head}: no reply")))
	}

	/// Changes the system settings by `change`: the companions follow the
	/// change, the main document too ([`Self::push_media`]).
	fn set_media(&mut self, change: impl FnOnce(&mut SystemMedia)) {
		let before = self.media.preferences();
		change(&mut self.media);
		let system = self.media.preferences();
		for i in 1..self.slots.len() {
			self.pane(i).preferences(system, Some(before));
		}
		self.push_media();
	}

	/// Tells the main document the system settings, with the extensions'
	/// overrides, that changed since it last heard, and draws a frame.
	fn push_media(&mut self) {
		let media = self.media.emulated(self.emulated);
		media.apply(&mut self.app, &mut self.applied);
		self.wants = true;
		self.frame();
	}

	/// Document `i`'s timeline time (ms): the main document's runs on the
	/// extensions' timeline.
	fn time_of(&self, i: usize) -> f64 {
		if i == 0 {
			self.main_clock.at(self.doc_now)
		} else {
			self.doc_now
		}
	}

	/// Hands the frame `sample` to the main document's extensions
	/// ([`Extension::frame`](stencil_window::Extension::frame)).
	fn frame_extensions(&mut self, sample: &perf::Sample, gpu: Option<f64>) {
		let (events, wakes) = self.perf.as_ref().map_or_default(Perf::pending);
		let timing = FrameTiming { sample, gpu, events, wakes, at: self.now };
		self.slots[0].extensions.frame(&timing);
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
			self.slots[0].frame_state.invalidate();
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
					self.wait_for(|app| Awaiting::work(done(app)))?;
					self.advance(then);
					return Ok(());
				},
				Settle::Await { on, then } => {
					self.wait_for(on)?;
					self.advance(then);
					return Ok(());
				},
				Settle::Retry(ready) => self.wait_for(|app| Awaiting::work(ready(app)))?,
			}
		}
	}

	/// Waits until `on` answers [`Awaiting::Nothing`]. Background work is
	/// waited for in real time with virtual time standing still, a frame
	/// drawn after each result and every [`WORK_POLL`] besides: how long the
	/// work takes never shows. Only while a recording films the wait does
	/// virtual time follow the wall clock, to show the work at its real pace.
	/// The app's own clock ([`Awaiting::Clock`]) runs a frame at a time.
	fn wait_for(&mut self, on: impl Fn(&A) -> Awaiting) -> Result<(), String> {
		let start = Instant::now();
		let mut last = start;
		// The first frame comes at once: what the command changed is laid out
		// before the work it set off answers (a new pane's shell is told its
		// size before it prints its first prompt).
		let mut first = true;
		loop {
			let step = match on(&self.app) {
				Awaiting::Nothing => return Ok(()),
				Awaiting::Clock => FRAME_MS,
				Awaiting::Work => {
					if !std::mem::take(&mut first) && self.wakes.recv_timeout(WORK_POLL).is_ok() {
						self.refresh();
					}
					if self.recording.is_some() {
						ms_since(last).max(FRAME_MS)
					} else {
						0.0
					}
				},
			};
			if start.elapsed() > A::TIMEOUT {
				return Err(format!("timed out after {}s", A::TIMEOUT.as_secs()));
			}
			last = Instant::now();
			self.advance(step);
		}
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
			stencil_time::clock::set_virtual(self.now);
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
			self.slots[i].frame_state.invalidate();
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
			if self.pane(i).dispatch_pending() {
				self.slots[i].frame_state.invalidate();
				ran = true;
			}
		}
		self.wants |= ran;
		ran
	}

	/// Resumes the document timeline after `freeze-anims`.
	pub fn thaw(&mut self) {
		self.frozen = false;
		self.apply_pace();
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
			stencil_time::clock::set_virtual(self.now);
			self.apply_pace();
			self.poll_wakes();
			let more = if self.perf.is_some() {
				self.timed_frame();
				self.deliver_queued();
				self.wants
			} else {
				// Without profiling the extensions see the update alone.
				let report = !self.slots[0].extensions.is_empty();
				let start = (report && !self.shot_costs).then(Instant::now);
				let (more, ticking) = self.update_frame(true);
				if report {
					let doc = self.app.doc();
					let why = perf::Why::of(doc, ticking, more);
					let sample = if let Some(start) = start {
						perf::Sample { update: ms_since(start), why, ..perf::Sample::default() }
					} else {
						// Keep the chart and recording populated by the real document
						// work, but model its cost instead of sampling the host
						// clock.
						let mut sample = perf::Sample { why, ..perf::Sample::default() };
						sample.flushed(doc.take_flush_times());
						sample.style = f64::from(sample.restyled) * 0.01;
						sample.layout = f64::from(sample.laid_out) * 0.01;
						sample.update = 0.08 + sample.style + sample.layout;
						sample.thread = sample.update;
						sample
					};
					self.frame_extensions(&sample, None);
				}
				more
			};
			let more = self.finish_clock_work(more);
			self.film();
			if self.now >= target {
				return more;
			}
		}
	}

	/// Holds virtual time still after a frame while work its coming due
	/// started runs off the app's UI thread
	/// ([`Doc::clock_work`](stencil_window::Doc::clock_work): a plugin's
	/// timer on its worker): waits for wakes in real time, applying each and
	/// drawing a frame, as a wait for background work does, so what the work
	/// shows lands at the time it came due. Gives up with a warning after
	/// [`Harness::TIMEOUT`]. Returns whether the last frame animated (`more`
	/// when none was drawn).
	fn finish_clock_work(&mut self, mut more: bool) -> bool {
		let start = Instant::now();
		while Pane::clock_work(&mut self.app) {
			if start.elapsed() > A::TIMEOUT {
				tracing::warn!(
					timeout_s = A::TIMEOUT.as_secs(),
					"work the clock started did not finish; time moves on"
				);
				break;
			}
			if self.wakes.recv_timeout(WORK_POLL).is_ok() {
				self.refresh();
			}
			more = self.frame();
		}
		more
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
				outln!("  record {}", rec.name);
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
			outln!("  video {name}  ({frames} frames, {encoded} encoded, {seconds:.2}s)");
		}
		Some(done)
	}

	/// Forces every document up to date after input or a scenario command,
	/// without an app tick or counting a display frame in the FPS meter.
	fn frame(&mut self) -> bool {
		self.update_frame(false).0
	}

	/// Updates every document at the current time, ticking on display
	/// frames. Returns whether another frame is needed and whether a tick
	/// requested one.
	fn update_frame(&mut self, display: bool) -> (bool, bool) {
		self.poll_wakes();
		self.settle_menus();
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let mut more = false;
		let mut ticking = false;
		// Serving may close what the extensions opened, or open more.
		let mut i = 0;
		while i < self.slots.len() {
			let now = self.time_of(i);
			let tick = display.then(|| self.tick_pane(i, now));
			ticking |= tick.as_ref().is_some_and(|tick| tick.ticking);
			more |= self.update_pane(i, now, false, tick);
			// What the extensions serve (the devtools agent's requests and
			// overlay) applies before the frame shows.
			if i == 0 && self.serve_extensions() {
				more |= self.update_pane(0, now, false, None);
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
		(self.deliver_queued() || more, ticking)
	}

	/// One display frame of the main document with timing: tick and update,
	/// then, when the window would draw it, paint and an offscreen render of
	/// the window's frame (companions update untimed).
	fn timed_frame(&mut self) {
		let _frame = tracing::trace_span!("frame").entered();
		self.settle_menus();
		for i in 1..self.slots.len() {
			let now = self.time_of(i);
			let tick = self.tick_pane(i, now);
			self.update_pane(i, now, false, Some(tick));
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
		let start = Instant::now();
		// A tick asking for frames draws them, as in the window.
		let span = tracing::trace_span!("tick").entered();
		let tick = self.tick_pane(0, main_now);
		let ticking = tick.ticking;
		drop(span);
		sample.tick = ms_since(start);
		let start = Instant::now();
		let span = tracing::trace_span!("update").entered();
		let more = self.update_pane(0, main_now, true, Some(tick));
		let more = (self.serve_extensions() && self.update_pane(0, main_now, true, None)) || more;
		drop(span);
		self.frames += 1;
		sample.update = ms_since(start);
		sample.flushed(self.app.doc().take_flush_times());
		// The elements behind the counts (`STENCIL_PERF_NODES`), from here
		// on for the next frame too.
		let trace = if self.perf.as_ref().is_some_and(Perf::traces_nodes) {
			let doc = self.app.doc();
			let trace = doc.take_work_trace();
			if trace.is_none() {
				doc.set_work_trace(true);
			}
			trace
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
		let clear = stencil_window::clear_color(Pane::background(&mut self.app), slot.transparent);
		slot
			.renderer
			.set_options(&self.gpu, &Pane::render_options(&mut self.app));
		let start = Instant::now();
		let doc = self.app.doc();
		let span = tracing::trace_span!("paint").entered();
		let (scene, glyphs) = doc.frame(&self.gpu, &mut slot.renderer);
		drop(span);
		sample.paint = ms_since(start);
		let span = tracing::trace_span!("render").entered();
		slot
			.renderer
			.render_offscreen(&self.gpu, scene, glyphs, w, h, scale, clear);
		drop(span);
		sample.painted(self.app.doc().take_paint_counts());
		sample.gfx = slot.renderer.frame_timings();
		sample.thread = perf::thread_cpu_ms() - cpu;
		sample.why = perf::Why::of(self.app.doc(), ticking, more);
		// Untimed: the next frame starts on an idle GPU (the window has the
		// swapchain's back-pressure instead), and this frame's GPU time is in.
		self.gpu.wait_idle();
		slot.renderer.poll_gpu_timing();
		let gpu = slot.renderer.take_gpu_times();
		self.frame_extensions(&sample, gpu.last().copied());
		if let Some(perf) = &mut self.perf {
			if let Some(trace) = trace {
				perf.nodes(work_json(self.app.doc(), &trace));
			}
			perf.record(sample, &gpu, None, more);
		}
	}

	/// Feeds one platform event to the target through the window driver's
	/// translation.
	fn platform(&mut self, event: platform::Event) -> bool {
		stencil_window::translate(event).is_some_and(|input| self.input(input))
	}

	/// Feeds one input event to the target; returns whether it was handled.
	fn input(&mut self, event: InputEvent) -> bool {
		self.poll_wakes();
		self.input_at = self.now;
		self.slots[self.target].frame_state.invalidate();
		self.apply_pace();
		let (start, cpu) = (Instant::now(), perf::thread_cpu_ms());
		let _input = tracing::trace_span!("input").entered();
		if self.target == 0 && self.intercept_extensions(&event) {
			self.wants = true;
			return true;
		}
		let mut requests = std::mem::take(&mut self.requests);
		let target = self.target();
		let handled = target.input(event);
		target.doc().drain_host_requests(&mut requests);
		let mut paste_primary = false;
		#[allow(clippy::iter_with_drain, reason = "reuse the request buffer allocation")]
		for request in requests.drain(..) {
			match request {
				HostRequest::Clipboard { text, html } => {
					self.clipboard =
						ClipboardData { text: Some(text), html, ..ClipboardData::default() };
				},
				HostRequest::PrimarySelection(text) => self.primary = Some(text),
				HostRequest::PastePrimary => paste_primary = true,
				// No system pointer to hide, software keyboard, edit menu,
				// loupe, input method or drag out of the window: `drag-end`
				// ends a drag.
				HostRequest::HidePointer
				| HostRequest::EndComposition
				| HostRequest::Tapped(_)
				| HostRequest::EditMenu(_)
				| HostRequest::Loupe(_)
				| HostRequest::StartDrag(_) => {},
			}
		}
		self.requests = requests;
		self.wants = true;
		self.input_ms += ms_since(start);
		self.input_cpu += perf::thread_cpu_ms() - cpu;
		// A middle click pastes the headless primary selection as Linux hosts
		// do: as Edit ▸ Paste pastes the clipboard, unless the document turned
		// middle-click paste off (the headless desktop leaves it on).
		if paste_primary
			&& self.target().doc().host_config().prefs.middle_paste != Some(false)
			&& let Some(text) = self.primary.clone()
		{
			self.paste(ClipboardData { text: Some(text), ..ClipboardData::default() }, true);
		}
		handled
	}

	/// Pastes `clipboard` (the headless clipboard for Edit ▸ Paste, the
	/// primary selection for a middle click): the target's
	/// [`Doc::paste`](stencil_window::Doc::paste) first, else its text into the
	/// focused field (`caret`). Returns whether anything took it.
	fn paste(&mut self, clipboard: ClipboardData, caret: bool) -> bool {
		self.poll_wakes();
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

	/// The modifier keys the scenario holds down on the target
	/// ([`Slot::held`]).
	fn held(&self) -> Modifiers {
		self.slots[self.target].held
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
		platform::Point::new(to[0], to[1])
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
	/// then key up, with `mods` and the modifier keys held ([`Slot::held`]).
	/// `typed` is the character for `type`, which takes the harness's
	/// per-key delay.
	fn press(
		&mut self,
		key: platform::Key,
		mods: platform::Modifiers,
		typed: Option<char>,
		commit: Option<&str>,
	) {
		let mods = synth::with_held(mods, self.held());
		let (ui_key, ui_mods) = (key.lowercase(), mods);
		let (code, unshifted) = key.us_physical();
		let physical = stencil_ui::Physical { code, unshifted };
		let down = InputEvent::KeyDown { key: ui_key, mods: ui_mods, repeat: false, physical };
		let handled = self.input(down);
		let caret = self.target().doc().input().caret().is_some();
		if !handled {
			if caret && let Some(text) = commit {
				self.input(InputEvent::Text(text.to_owned()));
			}
			match synth::edit_command(key, mods) {
				Some(platform::EditCommand::Paste) => {
					self.paste(self.clipboard.clone(), caret);
				},
				Some(command) if caret => {
					self.input(InputEvent::Command(command));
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
		outln!("  shot {name}  ({} elements)", shot["elements"]);
		Ok(shot)
	}

	/// Runs one control-protocol line (a [`Control`] command or a scenario,
	/// extension or world line: the set its first word belongs to reads
	/// it). Returns the reply result and whether it was `quit`.
	pub fn control(&mut self, line: &str) -> (Result<Option<Value>, String>, bool) {
		let head = line.split_whitespace().next().unwrap_or("");
		let _span = tracing::trace_span!("control", head).entered();
		// The command keeps its own time; animations it starts run on after.
		self.idle_at = None;
		self.idle_more = true;
		// Bare `a11y` inspects; with arguments it is the scenario command.
		let control = match self.commands.owner(head) {
			Some(Owner::Control | Owner::Scenario) => Control::parse(line),
			_ => None,
		};
		let Some(control) = control else {
			let result = match scenario::parse_line::<A::World>(&self.commands, line) {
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
		};
		(result, false)
	}

	/// `stats`: clocks, frame count, the target document's size, viewport,
	/// pointer, cursor, what keeps frames coming, its drag out of the window,
	/// phase timings, its renderer's GPU memory and what its extensions add
	/// (`stencil-webview`'s web views,
	/// [`Extension::stats`](stencil_window::Extension::stats)).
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
		let mut stats = json!({
			"target": name,
			"now": now,
			"docNow": doc_now,
			"frozen": frozen,
			"frames": frames,
			"nodes": doc.nodes.len(),
			"images": doc.images.len(),
			"viewport": [viewport.width, viewport.height, viewport.scale],
			"pointer": pointer,
			"cursor": doc.input().cursor().to_string(),
			"animating": control::animating_json(doc, next, doc_now),
			"drag": control::drag_json(doc),
			"ms": { "update": timings.update, "render": timings.render },
			"gpu": gpu,
		});
		if let Value::Object(map) = &mut stats {
			let (pane, slot, _) = self.parts(self.target);
			slot.extensions.stats(pane.doc(), map);
		}
		stats
	}
}

/// The main document and the session around it as one of its extensions'
/// hooks reaches them.
struct SessionDriver<'a, A: Harness> {
	/// The session (the extension taken out while this lives).
	session: &'a mut Session<A>,
}

impl<A: Harness> Driver for SessionDriver<'_, A> {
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
		Ui::click(&mut self.session.app, node)
	}

	fn state(&mut self) -> Value {
		self.session.app.state()
	}

	fn menus(&mut self) -> Value {
		Pane::menus(&mut self.session.app).map_or_else(no_menus_json, |m| m.json())
	}

	fn synced(&mut self) -> Synced<'_> {
		let target = self.session.target;
		self.session.synced(target)
	}

	fn synced_all(&mut self, each: &mut dyn FnMut(Synced<'_>)) {
		for i in 0..self.session.slots.len() {
			each(self.session.synced(i));
		}
	}

	fn changed(&mut self) {
		self.session.slots[0].frame_state.invalidate();
		self.session.wants = true;
		self.session.changed = true;
	}

	fn emulate(&mut self, emulation: &Emulation) {
		let session = &mut *self.session;
		let was = std::mem::replace(&mut session.emulated, *emulation);
		session
			.media
			.emulated(*emulation)
			.apply(&mut session.app, &mut session.applied);
		if was.focused != emulation.focused {
			let focused = emulation.focused.unwrap_or(session.media.focused);
			Pane::input(&mut session.app, InputEvent::WindowFocus(focused));
		}
		session.wants = true;
	}

	fn viewport(&self) -> (gfx::Size, f32) {
		let Viewport { width, height, scale } = self.session.slots[0].viewport;
		(gfx::Size::new(width, height), scale)
	}

	fn set_viewport(&mut self, width: f32, height: f32, scale: Option<f32>) {
		let scale = scale.unwrap_or(self.session.slots[0].viewport.scale);
		self
			.session
			.set_viewport(0, Viewport { width, height, scale });
		self.session.wants = true;
	}

	fn timeline(&mut self, timeline: Timeline) {
		let session = &mut *self.session;
		let now = session.doc_now;
		match timeline {
			Timeline::Run { rate } => {
				session.thaw();
				session.main_clock.thaw(now);
				session.main_clock.set_rate(now, rate);
			},
			Timeline::Freeze => session.main_clock.freeze(now),
			Timeline::MotionAt(ms) => {
				session.main_clock.freeze(now);
				Pane::doc(&mut session.app).seek_animations(ms);
			},
		}
		session.wants = true;
	}

	fn run(&mut self, command: &str) -> Result<Value, String> {
		// The lent extension's own words find it out of place (`no
		// extension runs …`); other extensions' run.
		let head = command.split_whitespace().next().unwrap_or("");
		if head == "target" {
			return Err(format!("{head}: not from an extension"));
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

	fn gpu_memory(&mut self, largest: usize) -> Option<GpuMemory> {
		Some(GpuMemory {
			renderer: self.session.slots[0].renderer.memory(largest),
			device:   self.session.gpu.allocated(),
		})
	}

	fn waker(&self) -> Wake {
		Wake::Channel(self.session.wake.clone())
	}

	/// Headless frames follow the commands' virtual time: nothing to ask.
	fn request_frame_after(&mut self, _ms: f64) {}

	fn open(&mut self, opening: Opening) -> Result<(), String> {
		self.session.open_companion(opening);
		Ok(())
	}

	fn raise(&mut self, name: &'static str) -> bool {
		self.session.opened.contains(&name)
	}

	fn close(&mut self, name: &'static str) {
		self.session.close_companion(name);
	}
}

/// Has `doc` sample its animations at `pace`, every frame while
/// `interacting`.
fn set_pace(doc: &mut Document, pace: stencil_ui::anim::Pace, interacting: bool) {
	let policy = doc.frame_policy();
	if policy.pace != pace || policy.interacting != interacting {
		doc.set_frame_policy(stencil_ui::anim::FramePolicy { pace, interacting, ..policy });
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

/// The class paths of the elements a frame restyled, laid out and wrote
/// (`trace`), as [`Perf::nodes`] takes them.
fn work_json(doc: &Document, trace: &stencil_ui::WorkTrace) -> Value {
	let paths = |ids: &[NodeId]| -> Vec<String> {
		ids.iter()
			.filter(|&&n| doc.contains(n))
			.map(|&n| dump::paths(doc, n).0)
			.collect()
	};
	json!({
		"restyled": paths(&trace.restyled),
		"laidOut": paths(&trace.laid_out),
		"emitted": paths(&trace.emitted),
	})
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
	stencil_image::write_png(&png, image.width, image.height, &image.pixels)
		.map_err(write_err(&png))?;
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
pub fn run_file<A: Harness>(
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
/// The session's prelude ([`Session::set_prelude`]) plays before the
/// scenario's own steps.
pub fn run_file_observed<A: Harness>(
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
	let steps = scenario::parse::<A::World>(&session.commands, &source, &file)?;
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

	outln!("{name}{suffix}  ({}x{}@{})", viewport.width, viewport.height, viewport.scale);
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
	if let Some(dir) = session.sheets.clone() {
		let reloads = control::reload_sheets(session.target().doc(), &dir);
		let mut read = 0;
		for reload in &reloads {
			let Ok(errors) = &reload.outcome else {
				continue;
			};
			read += 1;
			for error in errors {
				errln!(
					"  css: {}:{}:{}: {}",
					reload.file.display(),
					error.line,
					error.column,
					error.message
				);
			}
		}
		outln!("  css: {read} sheet(s) read again from {}", dir.display());
	}
	let prelude = std::mem::take(&mut session.prelude);
	let mut failed = None;
	for step in &prelude {
		match session.exec(&step.cmd) {
			Ok(_) | Err(ExecError::Unsupported(_)) => {},
			Err(ExecError::Failed(message)) => {
				failed = Some(RunError::Step {
					file: String::from("prelude"),
					line: step.line,
					src: step.src.clone(),
					message,
				});
				break;
			},
			Err(ExecError::Stop(_)) => break,
		}
	}
	session.prelude = prelude;
	if let Some(err) = failed {
		return Err(err);
	}
	let mut shots = Vec::new();
	for step in &steps[first..] {
		let _step = tracing::trace_span!("step", line = step.line).entered();
		match session.exec(&step.cmd) {
			Ok(_) => {},
			Err(ExecError::Unsupported(what)) => {
				errln!(
					"  {file}:{}: skipped `{}` ({what} is not implemented yet)",
					step.line,
					step.cmd
				);
			},
			Err(ExecError::Failed(message)) => return Err(step_err(step, message)),
			Err(ExecError::Stop(reason)) => {
				errln!("  {file}:{}: stopped: {reason}", step.line);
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
	use std::sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	};

	use stencil_ui::{DragData, DragOps, DropOp, EventKind, HasUi, Ui, css::Property as P};
	use stencil_window::{
		Action, App, Doc, GpuPolicy, Menu,
		grammar::{Form, Grammar, Token},
	};

	use super::*;
	use crate::scenario::{NoWorld, World};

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

	impl Harness for Notes {
		type World = NoWorld<Self>;
	}

	impl App for Notes {
		const ID: &'static str = "com.example.notes";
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
		/// The element the next frame's fit focuses, after the frame's own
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
		fn fit(&mut self, _now_ms: f64) -> bool {
			if let Some(node) = self.on_update.take() {
				self.ui.focus(node);
			}
			false
		}

		fn refresh(&mut self) {
			if let Some(node) = self.on_wake.take() {
				self.ui.focus(node);
			}
		}
	}

	impl Harness for Relay {
		type World = NoWorld<Self>;
	}

	impl App for Relay {
		const ID: &'static str = "com.example.relay";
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

	impl Harness for Board {
		type World = NoWorld<Self>;
	}

	impl App for Board {
		const ID: &'static str = "com.example.board";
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
		assert_eq!(session.app().ui.input().pressed(), None, "the swallowed release was delivered");
	}

	/// A document whose body holds a focused edit context, logging the text
	/// input it gets and answering Copy with `sel`.
	struct Pad {
		/// The UI.
		ui:     Ui<Self>,
		/// Text input as the edit context got it.
		log:    Vec<stencil_ui::BeforeInput>,
		/// Virtual frames since opening.
		frames: usize,
	}

	impl HasUi for Pad {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl GpuPolicy for Pad {
		fn render_options(&mut self) -> stencil_ui::gfx::RenderOptions {
			stencil_ui::gfx::RenderOptions { max_fps: Some(30), ..Default::default() }
		}
	}

	impl Doc for Pad {
		fn gpu(&mut self) -> Option<&mut dyn GpuPolicy> {
			Some(self)
		}

		fn frame_clock(&mut self, _now_ms: f64) {
			self.frames += 1;
		}
	}

	impl Harness for Pad {
		type World = NoWorld<Self>;
	}

	impl App for Pad {
		const ID: &'static str = "com.example.pad";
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
						pad.ui.copy("sel".to_owned());
					}
					pad.log.push(input);
				}
				event.prevent();
			});
			ui.focus(pad);
			Ok(Self { ui, log: Vec::new(), frames: 0 })
		}
	}

	#[test]
	fn virtual_frames_ignore_the_window_frame_limit() {
		let mut session = Session::<Pad>::new(Vec::new()).expect("a GPU");
		let viewport = Viewport { width: 400.0, height: 300.0, scale: 1.0 };
		session
			.open("pad", PathBuf::new(), viewport, false, "")
			.expect("boots");
		assert_eq!(Pane::render_options(session.app()).max_fps, Some(30));
		let start = session.now;
		let frames = session.app().frames;
		let duration = 3.5 * FRAME_MS;
		session.advance(duration);
		assert_eq!(session.now, start + duration);
		assert_eq!(session.app().frames, frames + 4);
		for (_, doc) in session.documents() {
			assert_eq!(doc.frame_policy().max_hz, None);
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

	/// A button counting its clicks and a box whose opacity transitions over
	/// a second once the button is clicked, with world commands and the
	/// [`Probe`] extension.
	struct Lab {
		/// The UI.
		ui:       Ui<Self>,
		/// Clicks the button heard.
		clicks:   u32,
		/// The fading box.
		fade:     NodeId,
		/// The sides `resize-pane` was given.
		resized:  Vec<Side>,
		/// Wakes the session from the worker.
		wake:     Wake,
		/// The last `work` worker answered.
		answered: Arc<AtomicBool>,
	}

	impl Lab {
		/// The fading box's opacity.
		fn opacity(&self) -> f32 {
			let style = self.ui.node(self.fade).style();
			style.computed.number(P::Opacity).expect("an opacity")
		}
	}

	impl HasUi for Lab {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Lab {
		fn waker(&mut self, wake: Wake) {
			self.wake = wake;
		}
	}

	/// [`Lab`]'s world commands.
	#[derive(Clone, Debug, PartialEq, Grammar)]
	enum LabWorld {
		/// Resizes the pane towards a side (an app's word, beside the
		/// runtime's `resize W H`).
		#[op("resize-pane {side}")]
		ResizePane(Side),
		/// Starts a worker that answers after `ms` of real time and waits for
		/// the answer; `fade`: then for the box's fade to end.
		#[op("work {ms} [fade]")]
		Work {
			/// Real time (ms) the worker takes.
			ms:   u64,
			/// Wait for the fade too.
			fade: bool,
		},
	}

	/// Whether [`Lab`]'s worker answered.
	fn answered(lab: &Lab) -> bool {
		lab.answered.load(Ordering::Acquire)
	}

	/// The worker's answer (background work), then the fade (the app's clock).
	fn faded(lab: &Lab) -> Awaiting {
		if answered(lab) {
			Awaiting::clock(lab.opacity() >= 1.0)
		} else {
			Awaiting::Work
		}
	}

	/// A side.
	#[derive(Clone, Copy, Debug, PartialEq, Eq, Grammar)]
	enum Side {
		/// The left.
		#[op("left")]
		Left,
		/// The right.
		#[op("right")]
		Right,
	}

	impl World for LabWorld {
		type App = Lab;

		fn run(&self, lab: &mut Lab) -> Result<Settle<Lab>, CommandError> {
			match *self {
				Self::ResizePane(side) => {
					lab.resized.push(side);
					Ok(Settle::NONE)
				},
				Self::Work { ms, fade } => {
					lab.answered.store(false, Ordering::Release);
					let (flag, wake) = (Arc::clone(&lab.answered), lab.wake.clone());
					stencil_thread::Builder::new("lab-worker", stencil_thread::Qos::User)
						.spawn(move || {
							std::thread::sleep(Duration::from_millis(ms));
							flag.store(true, Ordering::Release);
							wake.wake();
						})
						.map_err(|e| CommandError::Failed(e.to_string()))?;
					Ok(if fade {
						Settle::Await { on: faded, then: 0.0 }
					} else {
						Settle::Until { done: answered, then: 0.0 }
					})
				},
			}
		}
	}

	/// A companion an extension opens.
	struct Panel {
		/// The UI.
		ui: Ui<Self>,
	}

	impl HasUi for Panel {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	impl Doc for Panel {}

	/// The `probe` words.
	const PROBE: stencil_window::grammar::CommandSet = stencil_window::grammar::CommandSet::new(
		"probe",
		&[Form::text("probe", "open|close|grab|served", "a test extension")],
	);

	/// A test extension: `probe open` and `probe close` open and close the
	/// companion `probe`, `probe grab` takes the next press from the
	/// document, `probe served` counts its serves.
	#[derive(Default)]
	struct Probe {
		/// The next press is its own.
		grab:   bool,
		/// Serves so far.
		served: u32,
	}

	impl<D: Doc> stencil_window::Extension<D> for Probe {
		fn commands(&self) -> Option<stencil_window::grammar::CommandSet> {
			Some(PROBE)
		}

		fn command(
			&mut self,
			driver: &mut dyn Driver,
			_line: &str,
			line: &[Token],
		) -> Result<Option<Value>, String> {
			match line.get(1).map(|t| t.text.as_str()) {
				Some("open") => {
					let panel = Panel { ui: Ui::new() };
					let options = platform::WindowOptions::default();
					let opening = Opening::new("probe", options, panel, Extensions::default());
					driver.open(opening).map(|()| None)
				},
				Some("close") => {
					driver.close("probe");
					Ok(None)
				},
				Some("grab") => {
					self.grab = true;
					Ok(None)
				},
				Some("served") => Ok(Some(json!(self.served))),
				_ => Err("probe: expected open|close|grab|served".to_owned()),
			}
		}

		fn serve(&mut self, _: &mut dyn Driver) -> bool {
			self.served += 1;
			false
		}

		fn intercept(&mut self, _: &mut dyn Driver, event: &InputEvent) -> bool {
			let press = matches!(event, InputEvent::PointerDown { .. } | InputEvent::PointerUp { .. });
			let took = self.grab && press;
			if matches!(event, InputEvent::PointerUp { .. }) {
				self.grab = false;
			}
			took
		}
	}

	impl Harness for Lab {
		type World = LabWorld;
	}

	impl App for Lab {
		const ID: &'static str = "com.example.lab";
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
			let answered = Arc::default();
			Ok(Self { ui, clicks: 0, fade, resized: Vec::new(), wake: Wake::Noop, answered })
		}

		fn extensions<D: Doc>() -> Extensions<D> {
			Extensions::default().with(Probe::default())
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

	#[test]
	fn an_extensions_words_open_and_close_its_companion_and_it_sees_input_first() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);

		run(&mut session, "probe open");
		assert_eq!(session.names(), "main, probe");
		run(&mut session, "target probe");
		run(&mut session, "target main");
		run(&mut session, "probe grab");
		run(&mut session, "click .go");
		assert_eq!(session.app.clicks, 0, "the extension took the press");
		run(&mut session, "click .go");
		assert_eq!(session.app.clicks, 1, "then input reaches the app again");
		let served = run(&mut session, "probe served").expect("a count");
		assert!(served.as_u64().is_some_and(|n| n > 0), "served after the frames: {served}");
		assert_eq!(
			session.control("probe nope").0,
			Err("probe: expected open|close|grab|served".to_owned())
		);

		run(&mut session, "probe close");
		assert_eq!(session.names(), "main");
		assert!(session.control("target probe").0.is_err());
	}

	#[test]
	fn a_world_word_runs_over_the_control_path_beside_the_runtimes_resize() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		// Control lines once tried the control commands first, so a control
		// word's argument error came back for a world line (`resize left`).
		// Each word has one owner now: the world's lines reach the world.
		assert_eq!(session.control("resize-pane left").0, Ok(None));
		assert_eq!(session.control("resize-pane right").0, Ok(None));
		assert_eq!(session.app.resized, [Side::Left, Side::Right]);
		let error = session
			.control("resize-pane up")
			.0
			.expect_err("no such side");
		assert!(error.contains("resize-pane"), "the world's own error: {error}");
		assert_eq!(session.control("resize 320 200").0, Ok(None));
		assert_eq!(session.slots[0].viewport.width, 320.0);
		assert_eq!(
			session.control("resize left").0,
			Err("resize: expected W H (positive)".to_owned())
		);
		let app = stencil_window::grammar::CommandSet::new(
			"app",
			Vec::leak(vec![Form::text("resize", "<dir>", "")]),
		);
		let collision = Commands::new(std::iter::empty(), app).expect_err("`resize` is taken");
		assert_eq!((collision.first, collision.second), ("control", "app"));
	}

	#[test]
	fn a_wait_for_background_work_holds_app_time_still() {
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);
		run(&mut session, "click .go");
		run(&mut session, "wait 100");
		let (now, opacity) = (session.now, session.app.opacity());
		assert!(opacity > 0.0 && opacity < 0.5, "the fade runs: {opacity}");

		// Real time passes while the worker works; app time does not, so
		// the fade stands where it was.
		run(&mut session, "work 300");
		assert!(answered(&session.app), "the wait lasted until the answer");
		assert_eq!(session.now, now, "no app time passed");
		assert_eq!(session.app.opacity(), opacity, "the fade stood still");

		// Once the work is in, the app's own clock runs to the fade's end:
		// the rest of its second, however long the work took.
		run(&mut session, "work 300 fade");
		assert_eq!(session.app.opacity(), 1.0);
		let ran = session.now - now;
		assert!((900.0 - 2.0 * FRAME_MS..=900.0 + 2.0 * FRAME_MS).contains(&ran), "ran {ran} ms");
	}

	#[test]
	fn the_timeline_rate_slows_transitions() {
		let opacity_after = |rate: f64| {
			let out = tempfile::tempdir().expect("a temp dir");
			let mut session = lab(out.path());
			SessionDriver { session: &mut session }.timeline(Timeline::Run { rate });
			let run = |session: &mut Session<Lab>, line: &str| session.control(line).0.expect(line);
			run(&mut session, "click .go");
			run(&mut session, "wait 400");
			let fade = session.app.fade;
			let opacity = session
				.app
				.doc()
				.node(fade)
				.style()
				.computed
				.number(P::Opacity);
			opacity.expect("an opacity")
		};
		let (normal, slow) = (opacity_after(1.0), opacity_after(0.25));
		assert!((0.3..0.5).contains(&normal), "400 of 1000 ms at full speed: {normal}");
		assert!((0.05..0.15).contains(&slow), "100 of 1000 ms at a quarter: {slow}");
	}

	#[test]
	fn battery_and_a_stopped_timeline_set_the_pace() {
		use stencil_ui::anim::Pace;
		let out = tempfile::tempdir().expect("a temp dir");
		let mut session = lab(out.path());
		let pace = |session: &mut Session<Lab>| session.app.doc().frame_policy().pace;
		assert_eq!(pace(&mut session), Pace::Ambient, "a window's pace by default");
		session.control("battery on").0.expect("battery on");
		assert_eq!(pace(&mut session), Pace::Saving);
		session.control("freeze-anims").0.expect("freeze-anims");
		assert_eq!(pace(&mut session), Pace::Full, "a stopped timeline samples exactly");
		session.control("thaw").0.expect("thaw");
		assert_eq!(pace(&mut session), Pace::Saving);
		session.control("battery off").0.expect("battery off");
		assert_eq!(pace(&mut session), Pace::Ambient);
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
		let off = Emulation { reduce_motion: Some(false), ..Emulation::default() };
		SessionDriver { session: &mut session }.emulate(&off);
		assert!(!reduced(&mut session), "the override wins");
		session
			.control("reduce-motion on")
			.0
			.expect("reduce-motion");
		assert!(!reduced(&mut session), "and outlives system changes");
		SessionDriver { session: &mut session }.emulate(&Emulation::default());
		assert!(reduced(&mut session), "the system's setting is back");
	}
}
