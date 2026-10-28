//! [`Target`]: what the agent can reach in the inspected window, implemented
//! by each driver (`stencil-window`'s window and headless session).

use serde_json::Value as Json;
use stencil_ui::{Document, EventKind, InputEvent, NodeId, gfx};

/// The inspected document and the app around it, as the driver lends them
/// to [`Inspector::serve`](crate::Inspector::serve) and
/// [`Inspector::intercept`](crate::Inspector::intercept).
///
/// Everything beyond [`Target::document`] needs the app's `Ui<A>` or the
/// driver: handlers, the app's state, its menus and system integration,
/// the media features, viewport and clock the driver feeds the document.
pub trait Target {
	/// The inspected document.
	fn document(&mut self) -> &mut Document;

	/// The inspected window's title (`Tern`, `Reel — review`).
	fn title(&self) -> String;

	/// The driver's clock in ms: a window's app time, a headless session's
	/// virtual time. [`Cx::now`](crate::Cx::now) and [`FrameStats::at`]
	/// count in it, so throttles and frame rates follow the session's
	/// virtual frames headless.
	fn now(&self) -> f64;

	/// Handlers on `node`: each one's event kind and whether it runs in the
	/// capture phase ([`stencil_ui::Ui::listeners`]).
	fn listeners(&mut self, node: NodeId) -> Vec<(EventKind, bool)>;

	/// Removes `node`'s handlers of `kind`, capture-phase ones too
	/// ([`stencil_ui::Ui::off`]).
	fn remove_listeners(&mut self, node: NodeId, kind: EventKind);

	/// Feeds `event` to the document as the user's input (handlers run).
	/// Returns whether a handler took it.
	fn input(&mut self, event: InputEvent) -> bool;

	/// Fires a primary click at `node` ([`stencil_ui::Ui::click`]).
	/// Returns whether a handler ran.
	fn click(&mut self, node: NodeId) -> bool;

	/// The app's state as its `state` control command reports it (`null`
	/// when the app reports none, or for a companion document).
	fn state(&mut self) -> Json;

	/// The document's native menus as the `menus` control command reports
	/// them (`null` without any).
	fn menus(&mut self) -> Json;

	/// The document's system integration as the `system` control command
	/// reports it (`null` without any).
	fn system(&mut self) -> Json;

	/// Emulates `media` for the document: `Some` overrides the system's
	/// value, `None` follows the system again (the driver remembers it).
	fn emulate(&mut self, media: &Media);

	/// The viewport: width and height in CSS px, device scale.
	fn viewport(&self) -> [f32; 3];

	/// Resizes the viewport (the window's content; headless, the session's
	/// viewport) to `width` × `height` CSS px, at device `scale` when given
	/// (headless only; windows keep the display's).
	fn set_viewport(&mut self, width: f32, height: f32, scale: Option<f32>);

	/// Drives the document timeline.
	fn clock(&mut self, clock: Clock);

	/// Runs one scenario command (a harness command such as `click .row` or
	/// one of the app's world commands) as `ctl` would.
	///
	/// # Errors
	/// The command does not parse, is not supported, or fails.
	fn run(&mut self, command: &str) -> Result<Json, String>;

	/// Writes `text` to the clipboard (the headless clipboard in a session).
	fn copy(&mut self, text: &str);

	/// The GPU memory the renderer drawing the document holds, with its
	/// `largest` fragment canvases; `None` when no renderer draws it.
	fn gpu_memory(&mut self, largest: usize) -> Option<GpuMemory>;
}

/// What [`Target::gpu_memory`] reports.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuMemory {
	/// The renderer's own count, by what holds it
	/// ([`gfx::Renderer::memory`]).
	pub renderer: gfx::Memory,
	/// What the device holds for the whole process, driver padding and
	/// drawables included ([`gfx::Gpu::allocated`]); `None` off Metal.
	pub device:   Option<u64>,
}

/// Media features the Rendering drawer emulates for the inspected document;
/// `None` follows the system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Media {
	/// `prefers-color-scheme: dark` (the app's appearance hook).
	pub dark: Option<bool>,
	/// `prefers-reduced-motion: reduce`.
	pub reduce_motion: Option<bool>,
	/// `prefers-reduced-transparency: reduce`.
	pub reduce_transparency: Option<bool>,
	/// `prefers-contrast: more`.
	pub increase_contrast: Option<bool>,
	/// The system's Differentiate Without Color.
	pub differentiate_without_color: Option<bool>,
	/// The window has key focus (`:focus-visible`, inactive styling).
	pub focused: Option<bool>,
}

/// The inspected document's timeline, as the Animations drawer drives it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clock {
	/// Runs at `rate` × real time (1 normal, 0.25 and 0.1 slow motion).
	Run {
		/// Speed relative to real time.
		rate: f64,
	},
	/// Stops (`freeze-anims`): document time stands still, timers wait.
	Freeze,
	/// Stops and puts every running animation `ms` into its run
	/// (`motion-at`).
	MotionAt(f64),
}

/// One frame of the inspected window, in ms of wall time per phase unless
/// noted: what `stencil-window`'s frame timing records, handed to
/// [`Inspector::frame`](crate::Inspector::frame) while the devtools are open.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameStats {
	/// When the frame ran, on [`Target::now`]'s clock.
	pub at:       f64,
	/// Input handling since the previous frame.
	pub input:    f64,
	/// The app's tick.
	pub tick:     f64,
	/// Document update (animations, callbacks, style, layout).
	pub update:   f64,
	/// Restyle time inside tick + update.
	pub style:    f64,
	/// Layout time inside tick + update.
	pub layout:   f64,
	/// Display-list build.
	pub paint:    f64,
	/// Renderer CPU time (plan, encode, acquire, present).
	pub render:   f64,
	/// GPU time, when the device has timestamps.
	pub gpu:      Option<f64>,
	/// Thread CPU time of the frame's main-thread work.
	pub thread:   f64,
	/// Elements restyled.
	pub restyled: u32,
	/// Boxes laid out.
	pub laid_out: u32,
	/// Boxes whose layout was written.
	pub emitted:  u32,
	/// Style and layout passes.
	pub flushes:  u32,
	/// Input events since the previous frame.
	pub events:   u32,
	/// Wakes since the previous frame.
	pub wakes:    u32,
	/// Running animations asked for the next frame.
	pub animated: bool,
	/// The app's tick asked for the next frame.
	pub ticked:   bool,
}
