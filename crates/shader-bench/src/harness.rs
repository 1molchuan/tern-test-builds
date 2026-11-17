//! Cases and their runners: GPU time per frame from timestamp queries, and
//! one captured frame per case for pixel parity.
//!
//! A [`Case::scene`] is drawn by the real [`Renderer`] (`render_offscreen`,
//! a window frame, timed from its first pass to its last); by default every
//! frame starts with [`Renderer::reset_caches`], so layer rasters, filters
//! and backdrops are redrawn instead of reused. A [`Case::raw`] encodes its
//! own passes, for pipelines outside the 2D renderer; a raw case creating a
//! module from a repo shader passes its source through
//! [`stencil_gfx::patch_wgsl`], so `sb compare` can swap the edited file in.

use stencil_color::Rgba;
use stencil_gfx::{GlyphImage, GlyphKey, GlyphSource, Gpu, RenderOptions, Renderer, Scene, wgpu};

/// Glyph source rasterizing every key to an opaque 3x3 block, so text draws
/// deterministically without fonts.
pub struct Blocks;

impl GlyphSource for Blocks {
	fn rasterize(&mut self, _key: GlyphKey) -> Option<GlyphImage> {
		Some(GlyphImage {
			width:  3,
			height: 3,
			left:   0,
			top:    3,
			data:   vec![255; 9],
			color:  false,
		})
	}
}

/// One captured frame: `width x height` pixels of 4 bytes, rows top to
/// bottom (RGBA for scene cases; raw cases pick their target's order).
pub struct Frame {
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
	/// `width * height * 4` bytes.
	pub bytes:  Vec<u8>,
}

/// A raw case's per-process state: its pipelines, buffers and targets.
pub trait RawFrame {
	/// Encodes one frame. The first pass takes `stamps.first()`'s writes and
	/// the last `stamps.last()`'s (one pass: `stamps.only()`).
	fn encode(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, stamps: &Stamps);
	/// The output of the frame just encoded and submitted, for parity.
	fn readback(&mut self, gpu: &Gpu) -> Frame;
}

/// Timestamp writes bracketing a raw frame's passes.
pub struct Stamps {
	set: wgpu::QuerySet,
}

impl Stamps {
	/// Render pass writes for the frame's first pass (start only).
	pub fn first(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
		self.render(true, false)
	}

	/// Render pass writes for the frame's last pass (end only).
	pub fn last(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
		self.render(false, true)
	}

	/// Render pass writes for a frame of one pass.
	pub fn only(&self) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
		self.render(true, true)
	}

	/// Compute pass writes: `start` and/or `end` of the frame.
	pub fn compute(&self, start: bool, end: bool) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
		Some(wgpu::ComputePassTimestampWrites {
			query_set:                     &self.set,
			beginning_of_pass_write_index: start.then_some(0),
			end_of_pass_write_index:       end.then_some(1),
		})
	}

	fn render(&self, start: bool, end: bool) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
		Some(wgpu::RenderPassTimestampWrites {
			query_set:                     &self.set,
			beginning_of_pass_write_index: start.then_some(0),
			end_of_pass_write_index:       end.then_some(1),
		})
	}
}

type Build = Box<dyn Fn(&Gpu, &mut Renderer) -> Scene>;
type Setup = Box<dyn Fn(&Gpu) -> Box<dyn RawFrame>>;

enum Kind {
	Scene {
		size:    [u32; 2],
		scale:   f32,
		clear:   Rgba,
		options: Option<RenderOptions>,
		steady:  bool,
		build:   Build,
	},
	Raw(Setup),
}

/// One benchmark. Names are `[a-z0-9_.-]+` and unique: they key the
/// comparison and name the captured frame's file.
pub struct Case {
	/// The case's name.
	pub name: String,
	kind:     Kind,
}

impl Case {
	/// A scene drawn by the renderer at `size` device px (scale 1, opaque
	/// black clear, caches reset every frame). `build` runs once per process
	/// and may upload images through the renderer.
	pub fn scene(
		name: &str,
		size: [u32; 2],
		build: impl Fn(&Gpu, &mut Renderer) -> Scene + 'static,
	) -> Self {
		Self {
			name: name.to_owned(),
			kind: Kind::Scene {
				size,
				scale: 1.0,
				clear: Rgba::BLACK,
				options: None,
				steady: false,
				build: Box::new(build),
			},
		}
	}

	/// Raw wgpu passes; `setup` runs once per process.
	pub fn raw(name: &str, setup: impl Fn(&Gpu) -> Box<dyn RawFrame> + 'static) -> Self {
		Self { name: name.to_owned(), kind: Kind::Raw(Box::new(setup)) }
	}

	/// Device px per logical px (scene cases).
	#[must_use]
	pub const fn scale(mut self, value: f32) -> Self {
		if let Kind::Scene { scale, .. } = &mut self.kind {
			*scale = value;
		}
		self
	}

	/// Clear color (scene cases). Keep it opaque: the capture is straight
	/// alpha, which hides premultiplied differences under low alpha.
	#[must_use]
	pub const fn clear(mut self, value: Rgba) -> Self {
		if let Kind::Scene { clear, .. } = &mut self.kind {
			*clear = value;
		}
		self
	}

	/// Renderer options, e.g. MSAA (scene cases).
	#[must_use]
	pub fn options(mut self, value: RenderOptions) -> Self {
		if let Kind::Scene { options, .. } = &mut self.kind {
			*options = Some(value);
		}
		self
	}

	/// Keeps the caches between frames (scene cases): times the steady
	/// state, where unchanged layers are reused.
	#[must_use]
	pub const fn steady(mut self) -> Self {
		if let Kind::Scene { steady, .. } = &mut self.kind {
			*steady = true;
		}
		self
	}
}

/// A case set up to draw frames: its renderer and scene, or its raw state.
pub enum Runner<'a> {
	/// A scene case.
	Scene {
		/// The case's parameters.
		case:     &'a Case,
		/// Draws it, with GPU timing on.
		renderer: Renderer,
		/// Built once.
		scene:    Scene,
	},
	/// A raw case.
	Raw {
		/// Its pipelines and targets.
		frame: Box<dyn RawFrame>,
		/// Times its frames.
		clock: Clock,
	},
}

impl<'a> Runner<'a> {
	/// Sets `case` up: builds its scene or raw state.
	///
	/// # Panics
	/// When the device has no timestamp queries.
	pub fn new(gpu: &Gpu, case: &'a Case) -> Self {
		match &case.kind {
			Kind::Scene { options, build, .. } => {
				let mut renderer = Renderer::new(gpu);
				if let Some(options) = options {
					renderer.set_options(gpu, options);
				}
				assert!(renderer.set_gpu_timing(gpu, true), "the device has no timestamp queries");
				let scene = build(gpu, &mut renderer);
				Self::Scene { case, renderer, scene }
			},
			Kind::Raw(setup) => Self::Raw { frame: setup(gpu), clock: Clock::new(gpu) },
		}
	}

	/// Draws one frame and returns its GPU time (ms), waiting for it.
	///
	/// # Panics
	/// When the renderer reports no GPU time for the frame.
	pub fn frame(&mut self, gpu: &Gpu) -> f64 {
		match self {
			Self::Scene { case, renderer, scene } => {
				let Kind::Scene { size, scale, clear, steady, .. } = &case.kind else {
					unreachable!("a scene runner has a scene case")
				};
				if !steady {
					renderer.reset_caches();
				}
				renderer.render_offscreen(gpu, scene, &mut Blocks, size[0], size[1], *scale, *clear);
				// The first poll resolves the finished frame's timestamps, the
				// second reads them.
				for _ in 0..2 {
					gpu.wait_idle();
					renderer.poll_gpu_timing(gpu);
				}
				let times = renderer.take_gpu_times();
				assert_eq!(times.len(), 1, "{}: no GPU time for a frame", case.name);
				times[0]
			},
			Self::Raw { frame, clock } => clock.frame(gpu, frame.as_mut()),
		}
	}

	/// One frame's pixels, for parity: a scene read back through
	/// `render_to_image` (straight alpha, RGBA), a raw case's `readback`.
	pub fn capture(&mut self, gpu: &Gpu) -> Frame {
		match self {
			Self::Scene { case, renderer, scene } => {
				let Kind::Scene { size, scale, clear, .. } = &case.kind else {
					unreachable!("a scene runner has a scene case")
				};
				let image =
					renderer.render_to_image(gpu, scene, &mut Blocks, size[0], size[1], *scale, *clear);
				Frame {
					width:  image.width,
					height: image.height,
					bytes:  image.pixels.iter().flat_map(|p| p.0).collect(),
				}
			},
			Self::Raw { frame, clock } => {
				clock.frame(gpu, frame.as_mut());
				frame.readback(gpu)
			},
		}
	}
}

/// Reads back a 2D texture of a 4-byte format (`COPY_SRC` usage) as stored.
pub fn read_texture(gpu: &Gpu, texture: &wgpu::Texture) -> Frame {
	let (width, height) = (texture.width(), texture.height());
	let row =
		(width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
	let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
		label:              Some("shader-bench readback"),
		size:               u64::from(row) * u64::from(height),
		usage:              wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
		mapped_at_creation: false,
	});
	let mut encoder = gpu
		.device
		.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
	encoder.copy_texture_to_buffer(
		texture.as_image_copy(),
		wgpu::TexelCopyBufferInfo {
			buffer: &buffer,
			layout: wgpu::TexelCopyBufferLayout {
				offset:         0,
				bytes_per_row:  Some(row),
				rows_per_image: Some(height),
			},
		},
		texture.size(),
	);
	gpu.queue.submit([encoder.finish()]);
	let bytes = map(gpu, &buffer);
	let bytes = bytes
		.chunks_exact(row as usize)
		.flat_map(|r| &r[..(width * 4) as usize])
		.copied()
		.collect();
	Frame { width, height, bytes }
}

/// Maps `buffer` (`MAP_READ`) after the queued work and copies it out.
fn map(gpu: &Gpu, buffer: &wgpu::Buffer) -> Vec<u8> {
	let slice = buffer.slice(..);
	slice.map_async(wgpu::MapMode::Read, |r| r.expect("map the readback buffer"));
	gpu.wait_idle();
	let bytes = slice
		.get_mapped_range()
		.expect("read the mapped readback")
		.to_vec();
	buffer.unmap();
	bytes
}

/// Two timestamps (query 0 starts the span, 1 ends it), read back once the
/// work that wrote them completed: Metal writes a pass's samples only when
/// its command buffer completes, so a resolve in the same command buffer
/// reads the previous frame's.
pub struct Clock {
	stamps:   Stamps,
	resolve:  wgpu::Buffer,
	readback: wgpu::Buffer,
	period:   f64,
}

impl Clock {
	fn new(gpu: &Gpu) -> Self {
		assert!(
			gpu.device
				.features()
				.contains(wgpu::Features::TIMESTAMP_QUERY),
			"the device has no timestamp queries"
		);
		let buffer = |label, usage| {
			gpu.device.create_buffer(&wgpu::BufferDescriptor {
				label: Some(label),
				size: 16,
				usage,
				mapped_at_creation: false,
			})
		};
		Self {
			stamps:   Stamps {
				set: gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
					label: Some("shader-bench stamps"),
					ty:    wgpu::QueryType::Timestamp,
					count: 2,
				}),
			},
			resolve:  buffer(
				"shader-bench resolve",
				wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
			),
			readback: buffer(
				"shader-bench stamps readback",
				wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
			),
			period:   f64::from(gpu.queue.get_timestamp_period()),
		}
	}

	/// Encodes, submits and times one raw frame (ms).
	fn frame(&self, gpu: &Gpu, frame: &mut dyn RawFrame) -> f64 {
		let mut encoder = gpu
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
		frame.encode(gpu, &mut encoder, &self.stamps);
		gpu.queue.submit([encoder.finish()]);
		self.read(gpu)
	}

	/// Waits for the GPU, then reads the span between the two stamps (ms).
	fn read(&self, gpu: &Gpu) -> f64 {
		gpu.wait_idle();
		let mut encoder = gpu
			.device
			.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
		encoder.resolve_query_set(&self.stamps.set, 0..2, &self.resolve, 0);
		encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.readback, 0, Some(16));
		gpu.queue.submit([encoder.finish()]);
		let bytes = map(gpu, &self.readback);
		let [start, end]: [u64; 2] = bytemuck::pod_read_unaligned(&bytes);
		#[expect(clippy::cast_precision_loss, reason = "tick deltas of a frame")]
		let ticks = end.saturating_sub(start) as f64;
		ticks * self.period / 1e6
	}
}
