//! Frame timing: CPU phases of window frames
//! ([`Renderer::draw`](crate::Renderer::draw),
//! [`Renderer::present`](crate::Renderer::present)) and, when enabled, the
//! GPU time of each presented frame from the device's timestamps
//! ([`gpu::Stopwatch`]). Apple GPUs sample only at pass boundaries (and not
//! in empty passes), so the frame's first render pass stamps the start and
//! the present pass the end; a Metal frame whose last pass only clears is
//! not timed.

use crate::{
	Gpu,
	gpu::{self, Lap},
};

/// CPU time (ms) and counters of the last render
/// ([`Renderer::frame_timings`](crate::Renderer::frame_timings)).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameTimings {
	/// Waiting for the next drawable (swapchain back-pressure).
	pub acquire_ms:   f64,
	/// Planning the frame (wall time) outside the fragment canvases: the
	/// serial prepass (glyph rasterization, content hashes), then the root
	/// canvas with its instance data upload.
	pub plan_ms:      f64,
	/// Rendering the fragment canvases planned this frame (wall time): each
	/// planned, uploaded and encoded, possibly on planning threads (which
	/// finish a command buffer each).
	pub fragments_ms: f64,
	/// Recording the root canvas's passes and the drawable pass (wall time).
	/// A frame shown ahead (Android, macOS) is submitted on the renderer's
	/// courier thread, which this leaves out.
	pub encode_ms:    f64,
	/// Submitting the frame's commands and presenting its drawable (includes
	/// the Core Animation commit during live resize). For a frame shown
	/// ahead, which the courier thread submits and presents: handing it
	/// over, and what this thread waited since the last present for the
	/// frame before to be shown (a GPU more than a frame behind).
	pub present_ms:   f64,
	/// Render passes encoded, including the final pass into the drawable.
	pub passes:       u32,
	/// Instanced draw calls encoded into the frame's passes (clears and the
	/// blit to the drawable excluded).
	pub draws:        u32,
	/// Offscreen targets created (texture allocations) while planning.
	pub created:      u32,
	/// Backdrop-filter results recomputed (the rest were reused).
	pub backdrops:    u32,
	/// This frame redrew the root canvas in full (resize, scale, caches reset,
	/// ...).
	pub full_redraw:  bool,
	/// Offscreen side renders (`render_to_texture` / `render_to_image`) since
	/// the previous frame.
	pub side_renders: u32,
	/// Render targets those side renders created.
	pub side_created: u32,
	/// Fragment canvases rendered this frame: planned again, or replaying
	/// their last plan ([`Self::replayed`]).
	pub canvases:     u32,
	/// Of [`Self::canvases`], those that replayed their last plan, patched
	/// for what they composite or their slots, instead of planning again.
	pub replayed:     u32,
	/// The window did not need a new drawable; the previous frame stays on
	/// screen ([`Renderer::present`](crate::Renderer::present)).
	pub unchanged:    bool,
}

/// Frames timed at once; a frame is skipped when every lap is busy.
const LAPS: usize = 4;

/// GPU frame timer over a [`gpu::Stopwatch`], a lap per frame in flight.
#[derive(Debug)]
pub struct GpuTimer {
	watch:   gpu::Stopwatch,
	/// Per lap: a submitted frame stamped it and its time is not read yet.
	running: [bool; LAPS],
	/// The lap this frame stamps, if one was free.
	cur:     Option<usize>,
	/// Completed GPU frame times (ms), oldest first, until taken.
	done:    Vec<f64>,
}

impl GpuTimer {
	/// A timer, or `None` when the device's passes write no timestamps.
	pub fn new(gpu: &Gpu) -> Option<Self> {
		let Some(watch) = gpu.device.stopwatch(LAPS as u32) else {
			tracing::debug!("the device has no pass timestamps: gpu frame timing unavailable");
			return None;
		};
		Some(Self { watch, running: [false; LAPS], cur: None, done: Vec::new() })
	}

	/// Picks this frame's lap (none when all are in flight: the frame goes
	/// untimed).
	pub fn select(&mut self) {
		self.cur = self.running.iter().position(|running| !running);
	}

	/// Leaves the current frame untimed when its final pass cannot stamp.
	pub const fn skip(&mut self) {
		self.cur = None;
	}

	/// The frame's start timestamp, for its first render pass: owned, so
	/// the canvas encoding it may be on a planning worker.
	pub fn first_stamp(&self) -> Option<Stamp> {
		self
			.cur
			.map(|lap| Stamp { watch: self.watch.clone(), lap: lap as u32 })
	}

	/// The stamp of the frame's last render pass (the end; also the start
	/// when `first` because no earlier pass took it).
	pub fn last_pass(&self, first: bool) -> Option<gpu::Stamp<'_>> {
		self.cur.map(|lap| gpu::Stamp {
			watch: &self.watch,
			lap:   lap as u32,
			begin: first,
			end:   true,
		})
	}

	/// Ends this frame's lap after submission and collects finished ones.
	pub fn submitted(&mut self) {
		self.map();
		self.collect();
	}

	/// Ends this frame's lap, once its frame was submitted: its time is read
	/// ([`Self::collect`]) when the GPU has finished it.
	pub const fn map(&mut self) {
		if let Some(lap) = self.cur.take() {
			self.running[lap] = true;
		}
	}

	/// Reads the times of the frames the GPU finished.
	pub fn collect(&mut self) {
		for (lap, running) in self.running.iter_mut().enumerate() {
			if !*running {
				continue;
			}
			match self.watch.lap(lap as u32) {
				Lap::Running => {},
				Lap::Done(ms) => {
					self.done.push(ms);
					*running = false;
				},
				Lap::Lost => *running = false,
			}
		}
	}

	/// Takes the GPU times (ms) of frames that completed since the last call.
	pub fn take(&mut self) -> Vec<f64> {
		std::mem::take(&mut self.done)
	}
}

/// The start timestamp of a timed frame ([`GpuTimer::first_stamp`]).
#[derive(Clone, Debug)]
pub struct Stamp {
	watch: gpu::Stopwatch,
	lap:   u32,
}

impl Stamp {
	/// The stamp of the render pass that starts the frame.
	pub const fn writes(&self) -> gpu::Stamp<'_> {
		gpu::Stamp { watch: &self.watch, lap: self.lap, begin: true, end: false }
	}
}
