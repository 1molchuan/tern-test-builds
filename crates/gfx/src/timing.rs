//! Frame timing: CPU phases of window frames
//! ([`Renderer::draw`](crate::Renderer::draw),
//! [`Renderer::present`](crate::Renderer::present)) and, when enabled, the
//! GPU time of each presented frame from timestamp
//! queries. Apple GPUs sample only at pass boundaries (and not in empty
//! passes), so the frame's first render pass writes the start and the present
//! pass the end; a Metal frame whose last pass only clears is not timed.
//! Metal writes a pass's samples only once its command buffer
//! completes (a resolve recorded after the pass in the same command buffer
//! reads the slot's previous values), so a frame's timestamps are resolved
//! in a command buffer of their own once the frame finished.

use std::sync::{
	Arc,
	atomic::{AtomicBool, Ordering},
};

use crate::Gpu;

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
	/// Encoding the root canvas's passes and the drawable pass, finishing the
	/// frame's command buffer (the fragment canvases encoded on the caller's
	/// thread included) and submitting every command buffer (wall time). A frame
	/// shown ahead (Android, macOS) is finished and submitted on the renderer's
	/// courier thread, which this leaves out.
	pub encode_ms:    f64,
	/// `present` (includes the Core Animation commit during live resize).
	/// For a frame shown ahead, which the courier thread presents: handing
	/// it over, and what this thread waited since the last present for the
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

/// Readback slots in flight; a frame is skipped when every slot is busy.
const SLOTS: usize = 4;
/// Bytes per slot in the resolve buffer (query resolves are 256-aligned).
const STRIDE: u64 = wgpu::QUERY_RESOLVE_BUFFER_ALIGNMENT;

/// Where a slot's frame is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
	/// No frame: the next one may take the slot.
	Free,
	/// The frame was submitted; `ready` is set once the GPU finished it.
	Running,
	/// Its timestamps were resolved and are being mapped; `ready` is set
	/// once the map completed.
	Mapping,
}

/// One readback buffer and its frame's progress.
struct Slot {
	/// `MAP_READ` copy of the two resolved timestamps.
	buf:   wgpu::Buffer,
	phase: Phase,
	/// Set by the work-done or map callback of the current phase.
	ready: Arc<AtomicBool>,
}

/// GPU frame timer over a timestamp query set.
pub struct GpuTimer {
	/// Two timestamps per slot.
	set:     wgpu::QuerySet,
	/// Resolve target, one aligned stride per slot.
	resolve: wgpu::Buffer,
	/// Readback ring.
	slots:   Vec<Slot>,
	/// The device's queue: work-done callbacks and the resolves.
	queue:   wgpu::Queue,
	/// The slot this frame writes, if one was free.
	cur:     Option<usize>,
	/// Nanoseconds per timestamp tick.
	period:  f64,
	/// Completed GPU frame times (ms), oldest first, until taken.
	done:    Vec<f64>,
}

impl std::fmt::Debug for GpuTimer {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("GpuTimer")
			.field("cur", &self.cur)
			.finish_non_exhaustive()
	}
}

impl GpuTimer {
	/// A timer, or `None` when the device lacks timestamp queries.
	pub fn new(gpu: &Gpu) -> Option<Self> {
		if !gpu
			.device
			.features()
			.contains(wgpu::Features::TIMESTAMP_QUERY)
		{
			tracing::debug!("the device has no timestamp queries: gpu frame timing unavailable");
			return None;
		}
		#[expect(clippy::cast_possible_truncation, reason = "SLOTS is 4")]
		let count = (SLOTS * 2) as u32;
		let set = gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
			label: Some("stencil frame timer"),
			ty: wgpu::QueryType::Timestamp,
			count,
		});
		let resolve = gpu.device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("stencil frame timer resolve"),
			size:               STRIDE * SLOTS as u64,
			usage:              wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
			mapped_at_creation: false,
		});
		let slots = (0..SLOTS)
			.map(|_| Slot {
				buf:   gpu.device.create_buffer(&wgpu::BufferDescriptor {
					label:              Some("stencil frame timer readback"),
					size:               16,
					usage:              wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
					mapped_at_creation: false,
				}),
				phase: Phase::Free,
				ready: Arc::new(AtomicBool::new(false)),
			})
			.collect();
		Some(Self {
			set,
			resolve,
			slots,
			queue: gpu.queue.clone(),
			cur: None,
			period: f64::from(gpu.queue.get_timestamp_period()),
			done: Vec::new(),
		})
	}

	/// Picks this frame's readback slot (none when all are in flight: the
	/// frame goes untimed).
	pub fn select(&mut self) {
		self.cur = self.slots.iter().position(|s| s.phase == Phase::Free);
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
			.map(|i| Stamp { set: self.set.clone(), index: query(i) })
	}

	/// Timestamp writes for the frame's last render pass (the end; also the
	/// start when `first` because no earlier pass took it).
	pub fn last_pass(&self, first: bool) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
		self.cur.map(|i| wgpu::RenderPassTimestampWrites {
			query_set:                     &self.set,
			beginning_of_pass_write_index: first.then_some(query(i)),
			end_of_pass_write_index:       Some(query(i) + 1),
		})
	}

	/// Ends this frame's slot after submission and collects finished ones.
	pub fn submitted(&mut self, gpu: &Gpu) {
		self.map();
		self.collect(gpu);
	}

	/// Ends this frame's slot, once its frame was submitted: its timestamps
	/// are resolved ([`Self::collect`]) when the GPU has finished it.
	pub fn map(&mut self) {
		if let Some(i) = self.cur.take() {
			let slot = &mut self.slots[i];
			slot.phase = Phase::Running;
			slot.ready.store(false, Ordering::Relaxed);
			let ready = Arc::clone(&slot.ready);
			self
				.queue
				.on_submitted_work_done(move || ready.store(true, Ordering::Release));
		}
	}

	/// Resolves the timestamps of finished frames into their readback
	/// buffers and maps them; reads back those whose map completed (a
	/// frame takes two calls: its resolve has to finish too).
	pub fn collect(&mut self, gpu: &Gpu) {
		let _ = gpu.device.poll(wgpu::PollType::Poll);
		let mut encoder = None;
		let mut resolved = [false; SLOTS];
		for (i, slot) in self.slots.iter_mut().enumerate() {
			if slot.phase != Phase::Running || !slot.ready.swap(false, Ordering::Acquire) {
				continue;
			}
			let encoder = encoder.get_or_insert_with(|| {
				gpu.device
					.create_command_encoder(&wgpu::CommandEncoderDescriptor {
						label: Some("stencil frame timer resolve"),
					})
			});
			let at = STRIDE * i as u64;
			encoder.resolve_query_set(&self.set, query(i)..query(i) + 2, &self.resolve, at);
			encoder.copy_buffer_to_buffer(&self.resolve, at, &slot.buf, 0, Some(16));
			slot.phase = Phase::Mapping;
			resolved[i] = true;
		}
		if let Some(encoder) = encoder {
			self.queue.submit([encoder.finish()]);
			for (slot, _) in self.slots.iter().zip(resolved).filter(|(_, r)| *r) {
				let ready = Arc::clone(&slot.ready);
				slot.buf.slice(..).map_async(wgpu::MapMode::Read, move |r| {
					ready.store(r.is_ok(), Ordering::Release);
				});
			}
		}
		for slot in &mut self.slots {
			if slot.phase != Phase::Mapping || !slot.ready.swap(false, Ordering::Acquire) {
				continue;
			}
			if let Ok(bytes) = slot.buf.slice(..).get_mapped_range() {
				let stamp = |at: usize| {
					bytes
						.get(at..)
						.and_then(<[u8]>::first_chunk)
						.map_or_default(|&b| u64::from_le_bytes(b))
				};
				let (t0, t1) = (stamp(0), stamp(8));
				if t1 > t0 {
					#[expect(clippy::cast_precision_loss, reason = "a frame is far below 2^52 ns")]
					self.done.push((t1 - t0) as f64 * self.period / 1e6);
				}
			}
			slot.buf.unmap();
			slot.phase = Phase::Free;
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
	set:   wgpu::QuerySet,
	index: u32,
}

impl Stamp {
	/// Timestamp writes for the render pass that starts the frame.
	pub const fn writes(&self) -> wgpu::RenderPassTimestampWrites<'_> {
		wgpu::RenderPassTimestampWrites {
			query_set:                     &self.set,
			beginning_of_pass_write_index: Some(self.index),
			end_of_pass_write_index:       None,
		}
	}
}

/// First query index of slot `i`.
#[expect(clippy::cast_possible_truncation, reason = "slot indices are below SLOTS")]
const fn query(i: usize) -> u32 {
	(i * 2) as u32
}
