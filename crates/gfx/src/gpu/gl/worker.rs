//! The device's thread: the one thread its context is current on. Every
//! creation, write, submission and present reaches it as a message, in the
//! order they were made, so nothing else ever waits for the context and
//! nothing waits with a deadline. Only calls that answer (`pipeline`,
//! `read_texture`, `wait`, a surface's setup) wait for it, without one.

use std::{
	collections::VecDeque,
	ffi::c_void,
	num::NonZeroU32,
	path::Path,
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicU64, Ordering},
	},
	time::{Duration, Instant},
};

use glow::HasContext;
use parking_lot::Mutex;
use stencil_hash::HashMap;

use super::{
	commands::GlCommands,
	conv::{self, Kind, Texels},
	info::{self, Version},
	platform::{Current, Display},
	program,
	replay::{Attachment, Attachments, BaseInstance, MultiDraw, Shadow},
	resources::{BufferInner, Slot, StreamSpares, TextureInner},
	surface::{GlDrawable, SurfaceState, Swap, interval},
	translate::{Dialect, Stage},
	watch::Watch,
};
use crate::gpu::{
	cache::Key,
	faults::Faults,
	types::{
		Address, Attribute, Caps, Error, Filter, Format, Lap, Step, SurfaceConfig, TextureWrite,
	},
};

/// `GL_TIMESTAMP_EXT` of `EXT_disjoint_timer_query`.
const TIMESTAMP_EXT: u32 = 0x8e28;
/// `GL_GPU_DISJOINT_EXT`.
const GPU_DISJOINT_EXT: u32 = 0x8fbb;

/// A GL object to delete.
#[derive(Clone, Copy, Debug)]
pub enum Gone {
	/// A texture.
	Texture(NonZeroU32),
	/// A renderbuffer.
	Renderbuffer(NonZeroU32),
	/// A buffer.
	Buffer(NonZeroU32),
	/// A sampler.
	Sampler(NonZeroU32),
	/// A program and its vertex array.
	Program(glow::NativeProgram, Option<glow::NativeVertexArray>),
}

/// A sampler's state.
#[derive(Clone, Copy, Debug)]
pub struct SamplerState {
	/// Wrap modes along u and v.
	pub address:    [Address; 2],
	/// Filter between texels.
	pub filter:     Filter,
	/// Filter between levels.
	pub mips:       Filter,
	/// Anisotropic taps.
	pub anisotropy: u16,
}

/// A buffer's first contents.
#[derive(Debug)]
pub enum Fill {
	/// Zeros.
	Zeros,
	/// These bytes, as long as the buffer.
	Bytes(Vec<u8>),
	/// None yet: a stream, written whole before it is read.
	Stream,
}

/// One vertex buffer slot of a pipeline to link.
#[derive(Clone, Debug)]
pub struct VertexSlot {
	/// Stride and step.
	pub slot:       Slot,
	/// Its attributes.
	pub attributes: Vec<Attribute>,
}

/// A program to link.
#[derive(Debug)]
pub struct Job {
	/// The pipeline's name, for messages.
	pub label:    String,
	/// Vertex stage GLSL.
	pub vertex:   Arc<Stage>,
	/// Fragment stage GLSL.
	pub fragment: Arc<Stage>,
	/// The vertex buffer slots.
	pub slots:    Vec<VertexSlot>,
}

/// A linked program.
#[derive(Debug)]
pub struct Linked {
	/// The program.
	pub program:        glow::NativeProgram,
	/// Its vertex array.
	pub vao:            Option<glow::NativeVertexArray>,
	/// The first-instance uniform's location.
	pub first_instance: Option<glow::NativeUniformLocation>,
}

/// Work for the device's thread.
#[derive(Debug)]
pub enum Msg {
	/// Make a texture.
	Texture(Arc<TextureInner>, Option<String>),
	/// Make a buffer.
	Buffer(Arc<BufferInner>, Fill, Option<String>),
	/// Make a sampler.
	Sampler(Arc<super::resources::SamplerInner>, SamplerState, Option<String>),
	/// Write texels (tightly packed rows).
	WriteTexture(Arc<TextureInner>, TextureWrite, Vec<u8>),
	/// Write bytes into a buffer.
	WriteBuffer(Arc<BufferInner>, u64, Vec<u8>),
	/// Replace a stream's contents.
	WriteStream {
		/// The stream's buffer.
		buffer: Arc<BufferInner>,
		/// Its new contents.
		bytes:  Vec<u8>,
		/// Where the memory goes back for the next write.
		spares: Arc<StreamSpares>,
	},
	/// Link a program.
	Pipeline(Box<Job>, flume::Sender<Result<Linked, Error>>),
	/// Run recorders, then present.
	Submit(Vec<GlCommands>, Option<GlDrawable>),
	/// Read texels back.
	Read(Arc<TextureInner>, [u32; 4], flume::Sender<Result<Vec<u8>, Error>>),
	/// Answer once the GPU ran everything.
	Wait(flume::Sender<()>),
	/// Answer once this prefix completed, without stopping the context thread.
	Fence(flume::Sender<()>),
	/// Set up a surface.
	Configure {
		/// The surface.
		surface: Arc<SurfaceState>,
		/// Its frames' texture (made by the message before).
		texture: Arc<TextureInner>,
		/// How.
		config:  SurfaceConfig,
		/// The answer.
		reply:   flume::Sender<Result<(), Error>>,
	},
	/// Let a surface's window go.
	DropSurface {
		/// The surface.
		surface: Arc<SurfaceState>,
		/// Answered once its EGL surface is gone.
		reply:   flume::Sender<()>,
	},
	/// Delete an object.
	Delete(Gone),
	/// Stop.
	Quit,
}

/// What the context offers beyond the versions the renderer needs.
#[derive(Clone, Copy, Debug)]
pub struct Features {
	/// The GLSL it compiles.
	pub dialect:     Dialect,
	/// Indexed draws add a base vertex (desktop, OpenGL ES 3.2).
	pub base_vertex: bool,
	/// `glCopyImageSubData` (desktop, OpenGL ES 3.2).
	pub copy_image:  bool,
	/// Timer queries.
	pub timer:       Timer,
	/// Most anisotropic taps (1: none).
	pub anisotropy:  f32,
	/// Objects get debug labels.
	pub labels:      bool,
	/// Linked programs come back from `glProgramBinary` (the driver lists a
	/// binary format).
	pub binaries:    bool,
}

/// Which timer queries the context has.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timer {
	/// None.
	None,
	/// Desktop `ARB_timer_query` (core since 3.3).
	Core,
	/// `EXT_disjoint_timer_query` (OpenGL ES).
	Ext,
}

/// What the device's handles and its thread share.
#[derive(Debug)]
pub struct Shared {
	/// What the device can do.
	pub caps:     Caps,
	/// What its context offers.
	pub features: Features,
	/// Where faults go.
	pub faults:   Arc<Faults>,
	/// The context was lost.
	pub lost:     AtomicBool,
	/// Why.
	pub reason:   Mutex<Option<String>>,
	/// Resets this context caused.
	pub hangs:    AtomicU64,
	/// Resets that dropped this context's work.
	pub failures: AtomicU64,
}

impl Shared {
	/// Whether the context was lost.
	pub fn lost(&self) -> bool {
		self.lost.load(Ordering::Acquire)
	}
}

/// GL entry points glow does not load: OpenGL ES's timer queries, desktop
/// buffer zeroing and the reset status.
#[derive(Debug, Default)]
pub struct Extra {
	reset:             Option<unsafe extern "system" fn() -> u32>,
	query_counter:     Option<unsafe extern "system" fn(u32, u32)>,
	query_u32:         Option<unsafe extern "system" fn(u32, u32, *mut u32)>,
	query_u64:         Option<unsafe extern "system" fn(u32, u32, *mut u64)>,
	clear_buffer_data: Option<unsafe extern "system" fn(u32, u32, u32, u32, *const c_void)>,
}

/// A timestamp whose query has not been read.
#[derive(Debug)]
struct Pending {
	query: glow::NativeQuery,
	watch: Arc<Watch>,
	lap:   u32,
	begin: bool,
	valid: bool,
}

/// The next two GPU trace laps share a sample ID; skip capture if all pairs are
/// in flight.
const TRACE_SAMPLES: usize = 8;

#[derive(Default)]
struct GpuTrace {
	watch:   Option<Arc<Watch>>,
	pending: [Option<u64>; TRACE_SAMPLES],
	next:    u64,
	active:  Option<u32>,
}

impl GpuTrace {
	/// Claims two laps without ever waiting for queries from past submissions.
	fn begin(&mut self) {
		let Some(slot) = self.pending.iter().position(Option::is_none) else {
			return;
		};
		let watch = self
			.watch
			.get_or_insert_with(|| Arc::new(Watch::new(2 * TRACE_SAMPLES as u32)));
		let lap = 2 * slot as u32;
		watch.clear(lap);
		watch.clear(lap + 1);
		self.pending[slot] = Some(self.next);
		self.next += 1;
		self.active = Some(lap);
	}

	/// The sample used to correlate CPU spans and GPU results.
	fn sample(&self) -> Option<u64> {
		self.active.and_then(|lap| self.pending[lap as usize / 2])
	}

	/// Emits both GPU durations without conflating them with the CPU or a native
	/// swap wait.
	fn collect(&mut self) {
		let Some(watch) = &self.watch else {
			return;
		};
		for (slot, sample) in self.pending.iter_mut().enumerate() {
			let Some(id) = *sample else {
				continue;
			};
			let lap = 2 * slot as u32;
			let (replay, present) = (watch.lap(lap), watch.lap(lap + 1));
			if matches!(replay, Lap::Running) || matches!(present, Lap::Running) {
				continue;
			}
			*sample = None;
			if let Lap::Done(ms) = replay {
				tracing::trace!(sample = id, gpu_ms = ms, "gl_gpu_replay");
			}
			if let Lap::Done(ms) = present {
				tracing::trace!(sample = id, gpu_ms = ms, "gl_gpu_present");
			}
		}
	}
}

/// The device's thread.
pub struct Worker {
	pub(super) gl:            glow::Context,
	current:                  Current,
	extra:                    Extra,
	pub(super) features:      Features,
	pub(super) shared:        Arc<Shared>,
	/// Framebuffers by attachments.
	fbos:                     HashMap<Attachments, glow::NativeFramebuffer>,
	/// Framebuffers copies attach layers to: read and draw.
	pub(super) scratch:       [glow::NativeFramebuffer; 2],
	/// The vertex array of pipelines without vertex buffers.
	pub(super) empty:         glow::NativeVertexArray,
	/// The last compiled vertex stage, reused across fragment variants.
	vertex:                   Option<(Arc<Stage>, glow::NativeShader)>,
	/// Native base-instance draws on GLES.
	pub(super) base_instance: Option<BaseInstance>,
	/// Compatible desktop draws submitted in batches.
	pub(super) multi_draw:    Option<MultiDraw>,
	gpu_trace:                GpuTrace,
	queries:                  Vec<glow::NativeQuery>,
	pending:                  Vec<Pending>,
	/// Completion waiters in GL command order. Sync objects never leave
	/// the context thread.
	fences:                   VecDeque<(glow::NativeFence, flume::Sender<()>)>,
	pub(super) shadow:        Shadow,
	/// The driver's vendor, renderer and version strings: what tells its
	/// program binaries from another driver's.
	driver:                   [String; 3],
}

/// Runs the device's thread: makes its context, answers `ready` with what
/// it can do, then takes work until told to stop.
pub fn run(
	display: Arc<Display>,
	rx: flume::Receiver<Msg>,
	faults: Arc<Faults>,
	ready: flume::Sender<Result<Arc<Shared>, Error>>,
) {
	let worker = match Worker::start(display, faults) {
		Ok(worker) => worker,
		Err(e) => {
			let _ = ready.send(Err(Error::Device(e)));
			return;
		},
	};
	let _ = ready.send(Ok(Arc::clone(&worker.shared)));
	worker.serve(&rx);
}

impl Worker {
	/// Makes the context current and reads what it can do.
	fn start(display: Arc<Display>, faults: Arc<Faults>) -> Result<Self, String> {
		let current = Current::create(Arc::clone(&display))?;
		// SAFETY: the context is current on this thread; EGL (WGL) hands out
		// GL entry points by name.
		let mut gl =
			unsafe { glow::Context::from_loader_function_cstr(|name| display.proc_address(name)) };
		// SAFETY: as above, for every GL call of this function.
		unsafe {
			let version_string = gl.get_parameter_string(glow::VERSION);
			let driver = [
				gl.get_parameter_string(glow::VENDOR),
				gl.get_parameter_string(glow::RENDERER),
				version_string.clone(),
			];
			let version = Version::parse(&version_string)
				.filter(|v| v.runs_renderer())
				.ok_or_else(|| format!("OpenGL {version_string} cannot run the renderer"))?;
			if display.debug && gl.supports_debug() {
				gl.enable(glow::DEBUG_OUTPUT);
				gl.debug_message_callback(log_debug_message);
			}
			let (caps, features) = probe(&gl, version);
			let extra = Extra::load(&display, &gl, version);
			let features = Features {
				timer: match features.timer {
					Timer::Ext
						if extra.query_counter.is_none()
							|| extra.query_u32.is_none()
							|| extra.query_u64.is_none() =>
					{
						Timer::None
					},
					timer => timer,
				},
				..features
			};
			let caps = Caps { timestamps: features.timer != Timer::None, ..caps };
			let scratch = [
				gl.create_framebuffer()
					.map_err(|e| format!("glGenFramebuffers: {e}"))?,
				gl.create_framebuffer()
					.map_err(|e| format!("glGenFramebuffers: {e}"))?,
			];
			let empty = gl
				.create_vertex_array()
				.map_err(|e| format!("glGenVertexArrays: {e}"))?;
			// Never changed: texel rows are tight, the renderer's front faces
			// wind counterclockwise in a clip space the shaders flip, and
			// blending adds.
			gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
			gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
			gl.front_face(glow::CW);
			gl.blend_equation(glow::FUNC_ADD);
			// GL dithers by default (the other APIs never do): a texel would
			// depend on where it was drawn, a reused raster differing from a
			// fresh one by a level.
			gl.disable(glow::DITHER);
			let shared = Arc::new(Shared {
				caps,
				features,
				faults,
				lost: AtomicBool::new(false),
				reason: Mutex::new(None),
				hangs: AtomicU64::new(0),
				failures: AtomicU64::new(0),
			});
			let base_instance = if version.es {
				BaseInstance::load(&gl, &display)
			} else {
				None
			};
			let multi_draw = if version.es {
				None
			} else {
				MultiDraw::load(&display)
			};
			Ok(Self {
				gl,
				current,
				extra,
				features,
				shared,
				fbos: HashMap::default(),
				scratch,
				empty,
				vertex: None,
				base_instance,
				multi_draw,
				gpu_trace: GpuTrace::default(),
				queries: Vec::new(),
				pending: Vec::new(),
				fences: VecDeque::new(),
				shadow: Shadow::default(),
				driver,
			})
		}
	}

	/// Takes work until told to stop or every sender is gone.
	fn serve(mut self, rx: &flume::Receiver<Msg>) {
		let mut poll = Instant::now();
		loop {
			let msg = if self.fences.is_empty() {
				let Ok(msg) = rx.recv() else { break };
				msg
			} else {
				if Instant::now() >= poll {
					self.poll_fences();
					poll = Instant::now() + Duration::from_millis(1);
					continue;
				}
				// Wake immediately for foreground work. Even a continuously
				// busy queue checks the oldest fence on the next poll.
				match rx.recv_deadline(poll) {
					Ok(msg) => msg,
					Err(flume::RecvTimeoutError::Timeout) => continue,
					Err(flume::RecvTimeoutError::Disconnected) => break,
				}
			};
			if matches!(msg, Msg::Quit) {
				break;
			}
			if self.shared.lost() {
				self.refuse(msg);
			} else {
				self.handle(msg);
			}
		}
		// Every resolved stamp's lap answers from now on.
		for pending in self.pending.drain(..) {
			pending.watch.record(pending.lap, pending.begin, None);
		}
	}

	/// Answers `msg` without the lost context.
	fn refuse(&mut self, msg: Msg) {
		let lost = || Error::Gpu(stencil_i18n::tr!("error.the_opengl_context_was_lost").into_owned());
		match msg {
			Msg::Pipeline(_, reply) => {
				let _ = reply.send(Err(lost()));
			},
			Msg::Read(_, _, reply) => {
				let _ = reply.send(Err(lost()));
			},
			Msg::Configure { reply, .. } => {
				let _ = reply.send(Err(lost()));
			},
			Msg::Wait(reply) | Msg::Fence(reply) => {
				let _ = reply.send(());
			},
			Msg::DropSurface { surface, reply } => {
				self.drop_surface(&surface);
				let _ = reply.send(());
			},
			Msg::Submit(commands, _) => {
				for (watch, lap) in commands.iter().flat_map(|c| &c.stamps) {
					watch.record(*lap, true, None);
				}
			},
			Msg::WriteStream { bytes, spares, .. } => spares.recycle(bytes),
			_ => {},
		}
	}

	/// Does `msg`.
	fn handle(&mut self, msg: Msg) {
		match msg {
			Msg::Texture(texture, label) => {
				self.shadow.texture_created(texture.kind);
				self.make_texture(&texture, label.as_deref());
			},
			Msg::Buffer(buffer, fill, label) => self.make_buffer(&buffer, fill, label.as_deref()),
			Msg::Sampler(sampler, state, label) => {
				self.make_sampler(&sampler, state, label.as_deref());
			},
			Msg::WriteTexture(texture, to, texels) => {
				if texture.name.get().is_some() {
					self.shadow.texture_uploaded(texture.kind);
				}
				self.write_texture(&texture, &to, &texels);
			},
			Msg::WriteBuffer(buffer, offset, bytes) => self.write_buffer(&buffer, offset, &bytes),
			Msg::WriteStream { buffer, bytes, spares } => {
				self.write_stream(&buffer, &bytes);
				spares.recycle(bytes);
			},
			Msg::Pipeline(job, reply) => {
				let link = self.link(&job);
				let _ = reply.send(link);
			},
			Msg::Submit(commands, present) => self.submit(commands, present),
			Msg::Read(texture, rect, reply) => {
				let _ = reply.send(self.read(&texture, rect));
			},
			Msg::Fence(reply) => self.fence(reply),
			Msg::Wait(reply) => {
				// SAFETY: the context is current on this thread.
				unsafe { self.gl.finish() };
				// Every fault of what came before is raised by the answer
				// (creations check as they are made).
				self.check("work before a wait");
				self.poll_stamps();
				self.check_reset();
				let _ = reply.send(());
			},
			Msg::Configure { surface, texture, config, reply } => {
				let _ = reply.send(self.configure(&surface, texture, &config));
			},
			Msg::DropSurface { surface, reply } => {
				self.drop_surface(&surface);
				let _ = reply.send(());
			},
			Msg::Delete(gone) => self.delete(gone),
			Msg::Quit => {},
		}
	}

	/// Marks this prefix and hands it to the driver, without waiting.
	fn fence(&mut self, reply: flume::Sender<()>) {
		// SAFETY: sync objects are core in both supported GL versions, and
		// the context is current here.
		// Native glow wraps even a null glFenceSync result in Ok.
		match unsafe { self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0) } {
			Ok(fence) if !fence.0.is_null() => {
				// SAFETY: submits the marker even if no more draws follow.
				unsafe { self.gl.flush() };
				self.fences.push_back((fence, reply));
			},
			_ => {
				self.check_reset();
				if !self.shared.lost() {
					self.check("fencing submitted work");
					self.lose("cannot fence submitted work");
				}
				let _ = reply.send(());
			},
		}
	}

	/// Zero-time probes only: while the GPU runs, the executor keeps taking
	/// draws, writes, presents and resource creation messages.
	fn poll_fences(&mut self) {
		self.check_reset();
		while let Some(&(fence, _)) = self.fences.front() {
			// SAFETY: a live sync object on its own context.
			match unsafe { self.gl.client_wait_sync(fence, 0, 0) } {
				glow::ALREADY_SIGNALED | glow::CONDITION_SATISFIED => {
					// SAFETY: no longer in use.
					unsafe { self.gl.delete_sync(fence) };
					let (_, reply) = self.fences.pop_front().unwrap();
					let _ = reply.send(());
				},
				glow::TIMEOUT_EXPIRED => return,
				_ => {
					self.check_reset();
					if !self.shared.lost() {
						self.lose("cannot observe completion of submitted work");
					}
					return;
				},
			}
		}
	}

	/// Raises what the GL reports since the last check, naming `what`.
	pub(super) fn check(&self, what: &str) {
		for _ in 0..8 {
			// SAFETY: the context is current on this thread.
			let error = unsafe { self.gl.get_error() };
			match error {
				glow::NO_ERROR => return,
				glow::OUT_OF_MEMORY => {
					self
						.shared
						.faults
						.raise(Error::OutOfMemory(what.to_owned()));
				},
				glow::CONTEXT_LOST => return,
				_ => {
					self.shared.faults.raise(Error::Gpu(stencil_i18n::tr!(
						"error.gl_error",
						what = what.to_string(),
						error = format!("{:#06x}", error)
					)));
				},
			}
		}
	}

	/// Labels object `name` of `identifier` for GPU debuggers.
	fn label(&self, identifier: u32, name: NonZeroU32, label: Option<&str>) {
		if self.features.labels
			&& let Some(label) = label
		{
			// SAFETY: the context is current on this thread and `name` is
			// one of its objects of `identifier`'s kind.
			unsafe { self.gl.object_label(identifier, name.get(), Some(label)) };
		}
	}

	/// Makes `texture`'s storage.
	fn make_texture(&self, texture: &TextureInner, label: Option<&str>) {
		let gl = &self.gl;
		let texels = Texels::of(texture.format, self.features.dialect.es);
		let [width, height] = texture.size.map(|n| n as i32);
		// SAFETY: the context is current on this thread.
		unsafe {
			match texture.kind {
				Kind::Plain | Kind::Array => {
					let raw = match gl.create_texture() {
						Ok(raw) => raw,
						Err(e) => {
							return self
								.shared
								.faults
								.raise(Error::Gpu(stencil_i18n::tr!("error.glgentextures", e = e)));
						},
					};
					let target = texture.kind.target();
					gl.bind_texture(target, Some(raw));
					if texture.kind == Kind::Array {
						let layers = texture.layers as i32;
						gl.tex_storage_3d(
							target,
							texture.mips as i32,
							texels.internal,
							width,
							height,
							layers,
						);
					} else {
						gl.tex_storage_2d(target, texture.mips as i32, texels.internal, width, height);
					}
					// Complete for loads through no sampler (float textures
					// are not filterable on every GL).
					gl.tex_parameter_i32(target, glow::TEXTURE_MIN_FILTER, glow::NEAREST as i32);
					gl.tex_parameter_i32(target, glow::TEXTURE_MAG_FILTER, glow::NEAREST as i32);
					gl.bind_texture(target, None);
					texture.name.set(raw.0);
					self.label(glow::TEXTURE, raw.0, label);
				},
				Kind::Renderbuffer => {
					let raw = match gl.create_renderbuffer() {
						Ok(raw) => raw,
						Err(e) => {
							return self
								.shared
								.faults
								.raise(Error::Gpu(stencil_i18n::tr!("error.glgenrenderbuffers", e = e)));
						},
					};
					gl.bind_renderbuffer(glow::RENDERBUFFER, Some(raw));
					let samples = if texture.samples > 1 {
						texture.samples as i32
					} else {
						0
					};
					gl.renderbuffer_storage_multisample(
						glow::RENDERBUFFER,
						samples,
						texels.internal,
						width,
						height,
					);
					gl.bind_renderbuffer(glow::RENDERBUFFER, None);
					texture.name.set(raw.0);
					self.label(glow::RENDERBUFFER, raw.0, label);
				},
			}
		}
		self.check(label.unwrap_or("texture"));
	}

	/// Makes `buffer`'s storage.
	fn make_buffer(&self, buffer: &BufferInner, fill: Fill, label: Option<&str>) {
		let gl = &self.gl;
		// SAFETY: the context is current on this thread.
		unsafe {
			let raw = match gl.create_buffer() {
				Ok(raw) => raw,
				Err(e) => {
					return self
						.shared
						.faults
						.raise(Error::Gpu(stencil_i18n::tr!("error.glgenbuffers", e = e)));
				},
			};
			// Every upload sets COPY_WRITE_BUFFER; replay never touches it.
			gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(raw));
			match fill {
				Fill::Bytes(bytes) => {
					gl.buffer_data_u8_slice(glow::COPY_WRITE_BUFFER, &bytes, glow::STATIC_DRAW);
				},
				Fill::Zeros => {
					if let Some(clear) = self.extra.clear_buffer_data {
						gl.buffer_data_size(
							glow::COPY_WRITE_BUFFER,
							buffer.size as i32,
							glow::STATIC_DRAW,
						);
						match gl.get_error() {
							glow::NO_ERROR => {
								// GL 4.3 core: `data = NULL` fills the entire buffer
								// store with zero without a CPU-side zero Vec.
								// `R8` handles arbitrary byte lengths (not just
								// multiples of 4).
								clear(
									glow::COPY_WRITE_BUFFER,
									glow::R8,
									glow::RED,
									glow::UNSIGNED_BYTE,
									std::ptr::null(),
								);
							},
							glow::OUT_OF_MEMORY => {
								self
									.shared
									.faults
									.raise(Error::OutOfMemory(label.unwrap_or("buffer").to_owned()));
							},
							glow::CONTEXT_LOST => {},
							error => {
								self.shared.faults.raise(Error::Gpu(stencil_i18n::tr!(
									"error.gl_error_2",
									detail = label.unwrap_or("buffer").to_string(),
									error = format!("{:#06x}", error)
								)));
							},
						}
					} else {
						let zeros = vec![0; buffer.size as usize];
						gl.buffer_data_u8_slice(glow::COPY_WRITE_BUFFER, &zeros, glow::STATIC_DRAW);
					}
				},
				Fill::Stream => {
					let size = buffer.size as i32;
					gl.buffer_data_size(glow::COPY_WRITE_BUFFER, size, glow::STREAM_DRAW);
				},
			}
			buffer.name.set(raw.0);
			self.label(glow::BUFFER, raw.0, label);
		}
		self.check(label.unwrap_or("buffer"));
	}

	/// Makes `sampler`.
	fn make_sampler(
		&self,
		sampler: &super::resources::SamplerInner,
		state: SamplerState,
		label: Option<&str>,
	) {
		let gl = &self.gl;
		// SAFETY: the context is current on this thread.
		unsafe {
			let raw = match gl.create_sampler() {
				Ok(raw) => raw,
				Err(e) => {
					return self
						.shared
						.faults
						.raise(Error::Gpu(stencil_i18n::tr!("error.glgensamplers", e = e)));
				},
			};
			gl.sampler_parameter_i32(raw, glow::TEXTURE_WRAP_S, conv::address(state.address[0]));
			gl.sampler_parameter_i32(raw, glow::TEXTURE_WRAP_T, conv::address(state.address[1]));
			gl.sampler_parameter_i32(
				raw,
				glow::TEXTURE_MIN_FILTER,
				conv::min_filter(state.filter, state.mips),
			);
			gl.sampler_parameter_i32(raw, glow::TEXTURE_MAG_FILTER, conv::mag_filter(state.filter));
			if state.anisotropy > 1 && self.features.anisotropy > 1.0 {
				let taps = f32::from(state.anisotropy).min(self.features.anisotropy);
				gl.sampler_parameter_f32(raw, glow::TEXTURE_MAX_ANISOTROPY, taps);
			}
			sampler.name.set(raw.0);
			self.label(glow::SAMPLER, raw.0, label);
		}
	}

	/// Writes tightly packed `texels` into `to` of `texture`.
	fn write_texture(&self, texture: &TextureInner, to: &TextureWrite, texels: &[u8]) {
		let Some(name) = texture.name.get() else {
			return;
		};
		let gl = &self.gl;
		let format = Texels::of(texture.format, self.features.dialect.es);
		let [x, y] = to.at.map(|n| n as i32);
		let [width, height] = to.size.map(|n| n as i32);
		let pixels = glow::PixelUnpackData::Slice(Some(texels));
		// SAFETY: the context is current on this thread and the texels
		// cover the region (the front checks it).
		unsafe {
			let target = texture.kind.target();
			gl.active_texture(glow::TEXTURE0);
			gl.bind_texture(target, Some(glow::NativeTexture(name)));
			match texture.kind {
				Kind::Array => gl.tex_sub_image_3d(
					target,
					to.mip as i32,
					x,
					y,
					to.layer as i32,
					width,
					height,
					1,
					format.format,
					format.ty,
					pixels,
				),
				Kind::Plain => gl.tex_sub_image_2d(
					target,
					to.mip as i32,
					x,
					y,
					width,
					height,
					format.format,
					format.ty,
					pixels,
				),
				Kind::Renderbuffer => {},
			}
			gl.bind_texture(target, None);
		}
	}

	/// Writes `bytes` into `buffer` from `offset`.
	fn write_buffer(&self, buffer: &BufferInner, offset: u64, bytes: &[u8]) {
		let Some(name) = buffer.name.get() else {
			return;
		};
		let dst = glow::NativeBuffer(name);
		// SAFETY: the context is current on this thread; the range is inside
		// the buffer (the front checks it).
		unsafe {
			self.gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(dst));
			self
				.gl
				.buffer_sub_data_u8_slice(glow::COPY_WRITE_BUFFER, offset as i32, bytes);
		}
	}

	/// Replaces a stream's contents with `bytes`: the storage submitted
	/// work reads is orphaned and the new contents go directly into fresh
	/// storage.
	fn write_stream(&self, buffer: &BufferInner, bytes: &[u8]) {
		let Some(name) = buffer.name.get() else {
			return;
		};
		let dst = glow::NativeBuffer(name);
		let gl = &self.gl;
		// SAFETY: the context is current on this thread; `bytes` fits the
		// buffer (the stream truncates it).
		unsafe {
			gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(dst));
			if bytes.len() as u64 == buffer.size {
				gl.buffer_data_u8_slice(glow::COPY_WRITE_BUFFER, bytes, glow::STREAM_DRAW);
			} else {
				gl.buffer_data_size(glow::COPY_WRITE_BUFFER, buffer.size as i32, glow::STREAM_DRAW);
				gl.buffer_sub_data_u8_slice(glow::COPY_WRITE_BUFFER, 0, bytes);
			}
		}
	}

	/// The program of `job`: its driver binary from the cache where the
	/// driver takes it back, else compiled and linked (and its binary kept
	/// for next time); then what is no part of a program, made the same on
	/// either path (its label, the first-instance uniform's location, its
	/// vertex array).
	fn link(&mut self, job: &Job) -> Result<Linked, Error> {
		let started = Instant::now();
		let dir = crate::gpu::cache::dir().filter(|_| self.features.binaries);
		let key = dir.map(|_| program::key(&self.driver, &job.vertex.source, &job.fragment.source));
		let cached = dir
			.zip(key)
			.and_then(|(dir, key)| key.load(dir))
			.and_then(program::decode);
		let bytes = cached.as_ref().map_or(0, |(_, binary)| binary.len());
		let had = cached.is_some();
		let loaded = cached.and_then(|(format, binary)| self.load(format, binary));
		let (program, outcome) = if let Some(program) = loaded {
			(program, "hit")
		} else {
			let program = self.build(job, dir.is_some())?;
			if let (Some(dir), Some(key)) = (dir, key) {
				self.keep(program, key, dir);
			}
			let outcome = match (dir, had) {
				(None, _) => "off",
				(Some(_), true) => "refused",
				(Some(_), false) => "miss",
			};
			(program, outcome)
		};
		let gl = &self.gl;
		tracing::debug!(
			pipeline = %job.label,
			outcome,
			bytes,
			ms = started.elapsed().as_secs_f64() * 1000.0,
			"gl program"
		);
		// SAFETY: the context is current on this thread and `program` is
		// one of its linked programs.
		unsafe {
			self.label(glow::PROGRAM, program.0, Some(job.label.as_str()));
			let first_instance = if job.vertex.first_instance {
				gl.get_uniform_location(program, naga::back::glsl::FIRST_INSTANCE_BINDING)
			} else {
				None
			};
			let vao = if job.slots.is_empty() {
				None
			} else {
				match self.vertex_array(&job.slots) {
					Ok(vao) => Some(vao),
					Err(e) => {
						self.gl.delete_program(program);
						return Err(e);
					},
				}
			};
			Ok(Linked { program, vao, first_instance })
		}
	}

	/// A program from a driver binary of `format`; `None` when the driver
	/// refuses it.
	fn load(&self, format: u32, binary: Vec<u8>) -> Option<glow::NativeProgram> {
		let gl = &self.gl;
		// SAFETY: the context is current on this thread; the driver checks
		// the binary and fails the link when it is not one of its own.
		unsafe {
			let program = gl.create_program().ok()?;
			gl.program_binary(program, &glow::ProgramBinary { buffer: binary, format });
			if gl.get_program_link_status(program) {
				return Some(program);
			}
			gl.delete_program(program);
			// A format it does not know is `GL_INVALID_ENUM`: no fault.
			while gl.get_error() != glow::NO_ERROR {}
			None
		}
	}

	/// Hands `program`'s driver binary to a background thread, which keeps
	/// it as `key`'s entry in `dir`: a write never holds up the device's
	/// thread (frames), only reading the binary out of the driver does.
	fn keep(&self, program: glow::NativeProgram, key: Key, dir: &'static Path) {
		// SAFETY: the context is current on this thread and `program` was
		// linked retrievable.
		let Some(binary) = (unsafe { self.gl.get_program_binary(program) }) else {
			tracing::debug!("the driver gave no program binary");
			return;
		};
		if binary.buffer.is_empty() {
			return;
		}
		tracing::debug!(bytes = binary.buffer.len(), format = binary.format, "gl program kept");
		stencil_thread::pool(stencil_thread::Qos::Background).spawn(move || {
			key.store(dir, &program::encode(binary.format, &binary.buffer));
		});
	}

	/// Compiles and links `job`'s GLSL; `retrievable` asks the driver to
	/// keep the binary for [`Self::keep`].
	fn build(&mut self, job: &Job, retrievable: bool) -> Result<glow::NativeProgram, Error> {
		// SAFETY: the context is current on this thread.
		let vertex = unsafe { self.vertex_shader(job) }?;
		let gl = &self.gl;
		// SAFETY: the context is current on this thread.
		unsafe {
			let fragment = self.compile(glow::FRAGMENT_SHADER, &job.fragment.source, &job.label)?;
			let program = match gl.create_program() {
				Ok(program) => program,
				Err(e) => {
					gl.delete_shader(fragment);
					return Err(Error::Gpu(stencil_i18n::tr!("error.glcreateprogram", e = e)));
				},
			};
			if retrievable {
				gl.program_binary_retrievable_hint(program, true);
			}
			gl.attach_shader(program, vertex);
			gl.attach_shader(program, fragment);
			gl.link_program(program);
			// Executables don't need attached shaders after the link. In
			// particular, a program mustn't keep an evicted vertex stage alive.
			gl.detach_shader(program, vertex);
			gl.detach_shader(program, fragment);
			gl.delete_shader(fragment);
			if !gl.get_program_link_status(program) {
				let log = gl.get_program_info_log(program);
				gl.delete_program(program);
				return Err(Error::Gpu(stencil_i18n::tr!(
					"error.pipeline_link_failed",
					detail = &job.label,
					log = &log
				)));
			}
			Ok(program)
		}
	}

	/// Reuses the compiled vertex stage when only the fragment stage changes.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn vertex_shader(&mut self, job: &Job) -> Result<glow::NativeShader, Error> {
		if let Some((stage, shader)) = &self.vertex
			&& Arc::ptr_eq(stage, &job.vertex)
		{
			return Ok(*shader);
		}
		// SAFETY: the caller's contract; the old shader is no longer attached.
		unsafe {
			let shader = self.compile(glow::VERTEX_SHADER, &job.vertex.source, &job.label)?;
			if let Some((_, previous)) = self.vertex.replace((Arc::clone(&job.vertex), shader)) {
				self.gl.delete_shader(previous);
			}
			Ok(shader)
		}
	}

	/// Compiles one stage.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn compile(
		&self,
		stage: u32,
		source: &str,
		label: &str,
	) -> Result<glow::NativeShader, Error> {
		let gl = &self.gl;
		// SAFETY: the caller's contract.
		unsafe {
			let shader = gl
				.create_shader(stage)
				.map_err(|e| Error::Gpu(stencil_i18n::tr!("error.glcreateshader", e = e)))?;
			gl.shader_source(shader, source);
			gl.compile_shader(shader);
			if gl.get_shader_compile_status(shader) {
				return Ok(shader);
			}
			let log = gl.get_shader_info_log(shader);
			gl.delete_shader(shader);
			let stage = if stage == glow::VERTEX_SHADER {
				"vertex"
			} else {
				"fragment"
			};
			Err(Error::Gpu(stencil_i18n::tr!(
				"error.pipeline_stage_does_not_compile",
				label = label.to_string(),
				stage = stage.to_string(),
				log = log
			)))
		}
	}

	/// A vertex array of `slots`' attributes, each slot a binding point the
	/// draws bind buffers to.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn vertex_array(
		&mut self,
		slots: &[VertexSlot],
	) -> Result<glow::NativeVertexArray, Error> {
		let gl = &self.gl;
		// SAFETY: the caller's contract.
		unsafe {
			let vao = gl
				.create_vertex_array()
				.map_err(|e| Error::Gpu(stencil_i18n::tr!("error.glgenvertexarrays", e = e)))?;
			gl.bind_vertex_array(Some(vao));
			for (index, slot) in slots.iter().enumerate() {
				let binding = index as u32;
				for attribute in &slot.attributes {
					let (size, ty, normalized, integer) = conv::attribute(attribute.format);
					gl.enable_vertex_attrib_array(attribute.location);
					if integer {
						gl.vertex_attrib_format_i32(attribute.location, size, ty, attribute.offset);
					} else {
						gl.vertex_attrib_format_f32(
							attribute.location,
							size,
							ty,
							normalized,
							attribute.offset,
						);
					}
					gl.vertex_attrib_binding(attribute.location, binding);
				}
				gl.vertex_binding_divisor(binding, u32::from(slot.slot.step == Step::Instance));
			}
			gl.bind_vertex_array(None);
			self.shadow.vao = None;
			Ok(vao)
		}
	}

	/// Runs `commands`, then presents `present`.
	fn submit(&mut self, commands: Vec<GlCommands>, present: Option<GlDrawable>) {
		if self.features.timer != Timer::None && tracing::enabled!(tracing::Level::TRACE) {
			self.gpu_trace.begin();
		}
		{
			let _span = tracing::trace_span!("gl_replay", sample = self.gpu_trace.sample()).entered();
			let timed = self.gpu_trace.active.is_some()
				&& commands.iter().any(|commands| !commands.ops.is_empty());
			if timed {
				self.trace_stamp(0, true);
			}
			for commands in commands {
				self.replay(commands.ops);
			}
			if timed {
				self.trace_stamp(0, false);
			}
		}
		if let Some(drawable) = present {
			self.present(&drawable.surface, drawable.damage.as_deref());
		} else {
			// SAFETY: the context is current on this thread.
			unsafe { self.gl.flush() };
		}
		self.gpu_trace.active = None;
		self.check("submission");
		self.check_reset();
		self.poll_stamps();
	}

	/// The framebuffer of `color` (with `depth`), made once per set of
	/// attachments; `None` when the GL refuses it (raised as a fault).
	pub(super) fn framebuffer(
		&mut self,
		color: &TextureInner,
		depth: Option<&TextureInner>,
	) -> Option<glow::NativeFramebuffer> {
		let key = Attachments {
			color: Attachment::of(color)?,
			depth: match depth {
				Some(depth) => Some(Attachment::of(depth)?),
				None => None,
			},
		};
		if let Some(&fbo) = self.fbos.get(&key) {
			return Some(fbo);
		}
		let gl = &self.gl;
		// SAFETY: the context is current on this thread.
		unsafe {
			let fbo = gl.create_framebuffer().ok()?;
			gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fbo));
			key.color
				.attach(gl, glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, 0);
			if let Some(depth) = key.depth {
				depth.attach(gl, glow::DRAW_FRAMEBUFFER, glow::DEPTH_ATTACHMENT, 0);
			}
			let status = gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
			if status != glow::FRAMEBUFFER_COMPLETE {
				gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
				gl.delete_framebuffer(fbo);
				self.shared.faults.raise(Error::Gpu(stencil_i18n::tr!(
					"error.framebuffer_of_x_is_incomplete",
					detail = format!("{:?}", color.format),
					detail_2 = format!("{:?}", color.size),
					detail_3 = format!("{:?}", color.samples),
					status = format!("{:#06x}", status)
				)));
				return None;
			}
			self.fbos.insert(key, fbo);
			Some(fbo)
		}
	}

	/// Reads `rect` of `texture`'s mip 0 (and layer 0).
	fn read(&mut self, texture: &TextureInner, rect: [u32; 4]) -> Result<Vec<u8>, Error> {
		let fbo = self.framebuffer(texture, None).ok_or_else(|| {
			Error::Gpu(stencil_i18n::tr!("error.the_texture_cannot_be_read").into_owned())
		})?;
		let texels = Texels::of(texture.format, self.features.dialect.es);
		let es = self.features.dialect.es;
		// GLSL ES reads one-channel targets only as RGBA.
		let widen = es && texture.format == Format::R8;
		let (format, bytes) = if widen {
			(glow::RGBA, 4)
		} else {
			(texels.format, texture.format.texel_bytes() as usize)
		};
		let [x, y, width, height] = rect;
		let mut out = vec![0; width as usize * height as usize * bytes];
		let gl = &self.gl;
		// SAFETY: the context is current on this thread; `out` holds the
		// rectangle in the format read.
		unsafe {
			gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
			gl.read_buffer(glow::COLOR_ATTACHMENT0);
			gl.read_pixels(
				x as i32,
				y as i32,
				width as i32,
				height as i32,
				format,
				texels.ty,
				glow::PixelPackData::Slice(Some(&mut out)),
			);
			gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
		}
		self.check("read_texture");
		if widen {
			out = out
				.as_chunks::<4>()
				.0
				.iter()
				.map(|texel| texel[0])
				.collect();
		}
		if texels.swap {
			conv::swap_red_blue(&mut out);
		}
		Ok(out)
	}

	/// Stamps the GPU time of now into `lap` of `watch`, read later.
	pub(super) fn stamp(&mut self, watch: &Arc<Watch>, lap: u32, begin: bool) {
		let query = match self.queries.pop() {
			Some(query) => Ok(query),
			// SAFETY: the context is current on this thread.
			None => unsafe { self.gl.create_query() },
		};
		let Ok(query) = query else {
			watch.record(lap, begin, None);
			return;
		};
		// SAFETY: the context is current on this thread and `query` is its
		// query object; the extension's entry point is loaded.
		unsafe {
			match (self.features.timer, self.extra.query_counter) {
				(Timer::Core, _) => self.gl.query_counter(query, glow::TIMESTAMP),
				(Timer::Ext, Some(counter)) => counter(query.0.get(), TIMESTAMP_EXT),
				_ => {
					self.queries.push(query);
					watch.record(lap, begin, None);
					return;
				},
			}
		}
		self
			.pending
			.push(Pending { query, watch: Arc::clone(watch), lap, begin, valid: true });
	}

	/// Adds a GPU timestamp to the active trace only, independently of renderer
	/// watches.
	fn trace_stamp(&mut self, phase: u32, begin: bool) {
		if let (Some(lap), Some(watch)) = (self.gpu_trace.active, &self.gpu_trace.watch) {
			let watch = Arc::clone(watch);
			watch.submitted(lap + phase);
			self.stamp(&watch, lap + phase, begin);
		}
	}

	/// Reads the stamps whose queries have their results.
	fn poll_stamps(&mut self) {
		if self.pending.is_empty() {
			self.gpu_trace.collect();
			return;
		}
		let gl = &self.gl;
		let extra = &self.extra;
		let timer = self.features.timer;
		// SAFETY: the context is current on this thread.
		let disjoint = timer == Timer::Ext && unsafe { gl.get_parameter_i32(GPU_DISJOINT_EXT) } != 0;
		let queries = &mut self.queries;
		self.pending.retain_mut(|pending| {
			pending.valid &= !disjoint;
			let id = pending.query.0.get();
			// SAFETY: the context is current on this thread, the query is
			// its own and the extension's entry points are loaded.
			let value = unsafe {
				match (timer, extra.query_u32, extra.query_u64) {
					(Timer::Core, ..) => {
						(gl.get_query_parameter_u32(pending.query, glow::QUERY_RESULT_AVAILABLE) != 0)
							.then(|| gl.get_query_parameter_u64(pending.query, glow::QUERY_RESULT))
					},
					(Timer::Ext, Some(get_u32), Some(get_u64)) => {
						let mut available = 0;
						get_u32(id, glow::QUERY_RESULT_AVAILABLE, &raw mut available);
						(available != 0).then(|| {
							let mut ns = 0;
							get_u64(id, glow::QUERY_RESULT, &raw mut ns);
							ns
						})
					},
					_ => Some(0),
				}
			};
			let Some(ns) = value else {
				return true;
			};
			let valid = timer != Timer::None && pending.valid;
			pending
				.watch
				.record(pending.lap, pending.begin, valid.then_some(ns));
			queries.push(pending.query);
			false
		});
		self.gpu_trace.collect();
	}

	/// Notices a lost context: a GPU reset, which this context or another
	/// caused.
	fn check_reset(&mut self) {
		let Some(status) = self.extra.reset else {
			return;
		};
		// SAFETY: the context is current on this thread and the entry point
		// is its reset status query.
		let status = unsafe { status() };
		let reason = match status {
			glow::NO_ERROR => return,
			glow::GUILTY_CONTEXT_RESET => {
				self.shared.hangs.fetch_add(1, Ordering::Relaxed);
				"the GPU was reset: this device's work hung it"
			},
			glow::INNOCENT_CONTEXT_RESET => "the GPU was reset by another process's work",
			_ => "the GPU was reset",
		};
		self.lose(reason);
	}

	/// Refuses further work when the GPU reset or its completion can no
	/// longer be established. Wake outstanding waiters after publishing loss.
	fn lose(&mut self, reason: &str) {
		self.shared.failures.fetch_add(1, Ordering::Relaxed);
		*self.shared.reason.lock() = Some(reason.to_owned());
		self.shared.lost.store(true, Ordering::Release);
		self.shared.faults.raise(Error::Gpu(stencil_i18n::tr!(
			"error.opengl_context_lost",
			reason = reason.to_string()
		)));
		for (fence, reply) in self.fences.drain(..) {
			// SAFETY: owned by this context; deletion is ignored after reset.
			unsafe { self.gl.delete_sync(fence) };
			let _ = reply.send(());
		}
		for pending in self.pending.drain(..) {
			pending.watch.record(pending.lap, pending.begin, None);
		}
	}

	/// Sets `surface` up: its EGL surface (again, after a loss) at the
	/// size and pacing asked for, frames rendered into `texture`.
	fn configure(
		&mut self,
		surface: &SurfaceState,
		texture: Arc<TextureInner>,
		config: &SurfaceConfig,
	) -> Result<(), Error> {
		if texture.name.get().is_none() {
			return Err(Error::OutOfMemory(
				stencil_i18n::tr!("error.the_surface_s_frame_texture").into_owned(),
			));
		}
		let display = Arc::clone(self.current.display());
		let mut swap = surface.swap.lock();
		if surface.lost.load(Ordering::Acquire) {
			self.release_window(&mut swap);
		}
		if let Some(window) = &swap.surface {
			display.resize(window, config.size);
		} else {
			// SAFETY: the window lives as long as the surface (the surface's
			// contract), which is being configured.
			let window =
				unsafe { display.window_surface(surface.window, &surface.config, config.size) }
					.map_err(|e| Error::Gpu(e.to_string()))?;
			swap.surface = Some(window);
		}
		swap.texture = Some(texture);
		swap.interval = interval(config.pacing, surface.config.intervals, display.platform);
		swap.pending = true;
		swap.opaque = config.opaque;
		swap.history.clear();
		surface.lost.store(false, Ordering::Release);
		Ok(())
	}

	/// Destroys `swap`'s window surface, first making the context current
	/// without it where it is.
	fn release_window(&mut self, swap: &mut Swap) {
		swap.history.clear();
		let Some(window) = swap.surface.take() else {
			return;
		};
		if self.current.drawing_to(&window)
			&& let Err(e) = self.current.offscreen()
		{
			tracing::warn!(error = %e, "making the context current without a window failed");
		}
		self.current.display().destroy_surface(window);
	}

	/// Lets `surface`'s window go.
	fn drop_surface(&mut self, surface: &SurfaceState) {
		let mut swap = surface.swap.lock();
		self.release_window(&mut swap);
		swap.texture = None;
	}

	/// Shows `surface`'s frame: blits its texture into the window's back
	/// buffer upside down (limited to the buffer-age repair region when
	/// supported and trustworthy `damage` was supplied) and swaps. A failure
	/// loses the surface, never the device.
	fn present(&mut self, surface: &SurfaceState, damage: Option<&[[u32; 4]]>) {
		if surface.lost.load(Ordering::Acquire) {
			return;
		}
		let swap = &mut *surface.swap.lock();
		let (Some(window), Some(texture)) = (&swap.surface, &swap.texture) else {
			return;
		};
		let texture = Arc::clone(texture);
		// Mesa's Intel driver under Wayland fails a present with no EGL
		// error set: the vendored khronos-egl reports `BadAccess` then.
		let lose = |what: &str, e: String| {
			tracing::warn!(error = %e, "{what} failed: the surface is lost");
			surface.lost.store(true, Ordering::Release);
		};
		if let Err(e) = self.current.draw_to(window) {
			swap.history.clear();
			lose("making the context current with the window", e);
			return;
		}
		if swap.pending {
			swap.pending = false;
			if let Err(e) = self.current.swap_interval(swap.interval) {
				tracing::debug!(error = %e, interval = swap.interval, "setting the swap interval failed");
			}
			if !self.features.dialect.es {
				// A context made without a config takes the default draw
				// buffer from the first surface it is made current with (Mesa,
				// after `EGL_MESA_configless_context`). This one went current
				// with none, so Mesa leaves desktop GL drawing to the front
				// buffer, which a Wayland window never shows: the blit would
				// miss the back buffer the swap attaches (transparent or
				// garbage).
				// SAFETY: the context is current on this thread with the
				// window's surface as its default framebuffer.
				unsafe {
					self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
					self.gl.draw_buffer(glow::BACK);
				}
			}
		}
		let (surface_size, buffer_age) = if damage.is_some() {
			(self.current.surface_size(window), self.current.buffer_age(window))
		} else {
			(None, None)
		};
		let plan = swap
			.history
			.plan(texture.size, damage, buffer_age, surface_size);
		let Some(fbo) = self.framebuffer(&texture, None) else {
			swap.history.clear();
			return;
		};
		let [width, height] = texture.size.map(|n| n as i32);
		let opaque_alpha = swap.opaque && surface.config.alpha;
		// The GPU sample ends before swap can wait on the window system.
		let repair = plan.repair.as_ref().is_none_or(|rects| !rects.is_empty());
		if repair {
			self.trace_stamp(1, true);
		}
		{
			let gl = &self.gl;
			// SAFETY: the context is current on this thread with the window's
			// surface as its default framebuffer.
			unsafe {
				gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
				gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
				match &plan.repair {
					None => {
						gl.disable(glow::SCISSOR_TEST);
						gl.blit_framebuffer(
							0,
							0,
							width,
							height,
							0,
							height,
							width,
							0,
							glow::COLOR_BUFFER_BIT,
							glow::NEAREST,
						);
						if opaque_alpha {
							// A window with alpha composites it: an opaque one keeps
							// 1.
							gl.color_mask(false, false, false, true);
							gl.clear_color(0.0, 0.0, 0.0, 1.0);
							gl.clear(glow::COLOR_BUFFER_BIT);
							gl.color_mask(true, true, true, true);
						}
					},
					Some(rects) if !rects.is_empty() => {
						gl.disable(glow::SCISSOR_TEST);
						for &[x, y, w, h] in rects {
							let x0 = x as i32;
							let y0 = y as i32;
							let x1 = (x + w) as i32;
							let y1 = (y + h) as i32;
							gl.blit_framebuffer(
								x0,
								y0,
								x1,
								y1,
								x0,
								height - y0,
								x1,
								height - y1,
								glow::COLOR_BUFFER_BIT,
								glow::NEAREST,
							);
						}
						if opaque_alpha {
							gl.enable(glow::SCISSOR_TEST);
							gl.color_mask(false, false, false, true);
							gl.clear_color(0.0, 0.0, 0.0, 1.0);
							for &[x, y, w, h] in rects {
								let x0 = x as i32;
								let w_i = w as i32;
								let h_i = h as i32;
								let y_bl = height - (y + h) as i32;
								gl.scissor(x0, y_bl, w_i, h_i);
								gl.clear(glow::COLOR_BUFFER_BIT);
							}
							gl.color_mask(true, true, true, true);
							gl.disable(glow::SCISSOR_TEST);
						}
					},
					Some(_) => {},
				}
				gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
			}
		}
		if repair {
			self.trace_stamp(1, false);
		}
		if let Some(window) = &swap.surface {
			let result = {
				let _span = tracing::trace_span!("gl_swap", sample = self.gpu_trace.sample()).entered();
				self.current.swap(window, plan.swap_damage.as_deref())
			};
			if let Err(e) = result {
				swap.history.clear();
				lose("swapping", e);
				if let Some(window) = &swap.surface
					&& self.current.drawing_to(window)
				{
					let _ = self.current.offscreen();
				}
			} else {
				swap.history.commit(plan);
			}
		}
	}

	/// Deletes `gone`, and the framebuffers it was attached to.
	fn delete(&mut self, gone: Gone) {
		self.shadow.forget_resource(gone);
		let gl = &self.gl;
		// SAFETY: the context is current on this thread and the object is
		// one of its own no handle names any more.
		unsafe {
			match gone {
				Gone::Texture(name) => gl.delete_texture(glow::NativeTexture(name)),
				Gone::Renderbuffer(name) => gl.delete_renderbuffer(glow::NativeRenderbuffer(name)),
				Gone::Buffer(name) => gl.delete_buffer(glow::NativeBuffer(name)),
				Gone::Sampler(name) => gl.delete_sampler(glow::NativeSampler(name)),
				Gone::Program(program, vao) => {
					gl.delete_program(program);
					if let Some(vao) = vao {
						gl.delete_vertex_array(vao);
					}
					// A later object may take a deleted one's name.
					self.shadow.forget_program();
				},
			}
		}
		if let Gone::Texture(name) | Gone::Renderbuffer(name) = gone {
			let renderbuffer = matches!(gone, Gone::Renderbuffer(_));
			self.fbos.retain(|key, fbo| {
				let keep = !key.names(name, renderbuffer);
				if !keep {
					// SAFETY: as above.
					unsafe { gl.delete_framebuffer(*fbo) };
				}
				keep
			});
		}
	}
}

impl Extra {
	/// Loads what `version`'s context offers.
	fn load(display: &Display, gl: &glow::Context, version: Version) -> Self {
		let extensions = gl.supported_extensions();
		let has = |name: &str| extensions.contains(name);
		let address = |name: &std::ffi::CStr| {
			let address = display.proc_address(name);
			(!address.is_null()).then_some(address)
		};
		// SAFETY: each name is looked up only where the context offers it,
		// and has the C signature of the field it fills.
		unsafe {
			let reset_name = if !version.es && version.at_least(4, 5) {
				Some(c"glGetGraphicsResetStatus")
			} else if has("GL_KHR_robustness") {
				Some(if version.es {
					c"glGetGraphicsResetStatusKHR"
				} else {
					c"glGetGraphicsResetStatus"
				})
			} else if has("GL_ARB_robustness") {
				Some(c"glGetGraphicsResetStatusARB")
			} else if has("GL_EXT_robustness") {
				Some(c"glGetGraphicsResetStatusEXT")
			} else {
				None
			};
			let timer = version.es && has("GL_EXT_disjoint_timer_query");
			let clear_buffer =
				!version.es && (version.at_least(4, 3) || has("GL_ARB_clear_buffer_object"));
			Self {
				reset:             reset_name.and_then(address).map(|f| {
					std::mem::transmute::<*const c_void, unsafe extern "system" fn() -> u32>(f)
				}),
				query_counter:     timer
					.then(|| address(c"glQueryCounterEXT"))
					.flatten()
					.map(|f| {
						std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, u32)>(f)
					}),
				query_u32:         timer
					.then(|| address(c"glGetQueryObjectuivEXT"))
					.flatten()
					.map(|f| {
						std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, u32, *mut u32)>(
							f,
						)
					}),
				query_u64:         timer
					.then(|| address(c"glGetQueryObjectui64vEXT"))
					.flatten()
					.map(|f| {
						std::mem::transmute::<*const c_void, unsafe extern "system" fn(u32, u32, *mut u64)>(
							f,
						)
					}),
				clear_buffer_data: clear_buffer
					.then(|| address(c"glClearBufferData"))
					.flatten()
					.map(|f| {
						std::mem::transmute::<
							*const c_void,
							unsafe extern "system" fn(u32, u32, u32, u32, *const c_void),
						>(f)
					}),
			}
		}
	}
}

/// What the context can do, and offers beyond what the renderer needs.
///
/// # Safety
/// The context is current on this thread.
unsafe fn probe(gl: &glow::Context, version: Version) -> (Caps, Features) {
	let extensions = gl.supported_extensions();
	let has = |name: &str| extensions.contains(name);
	// SAFETY: the caller's contract, for every GL call here.
	unsafe {
		let renderer = gl.get_parameter_string(glow::RENDERER).to_ascii_lowercase();
		let es = version.es;
		let dialect = Dialect {
			es,
			es32: es && version.at_least(3, 2),
			draw_parameters: !es && has("GL_ARB_shader_draw_parameters"),
		};
		// llvmpipe's anisotropic filtering reads zero where a sample's
		// gradients are zero (a texture coordinate constant over a draw: two
		// of stencil-model's textured tests, on desktop GL and GLES alike,
		// whose untextured and varying-coordinate siblings pass): there it
		// filters without.
		let anisotropic = !renderer.contains("llvmpipe")
			&& (has("GL_EXT_texture_filter_anisotropic")
				|| has("GL_ARB_texture_filter_anisotropic")
				|| (!es && version.at_least(4, 6)));
		let anisotropy = if anisotropic {
			gl.get_parameter_f32(glow::MAX_TEXTURE_MAX_ANISOTROPY)
				.max(1.0)
		} else {
			1.0
		};
		let timer = if !es {
			Timer::Core
		} else if has("GL_EXT_disjoint_timer_query") {
			Timer::Ext
		} else {
			Timer::None
		};
		// The counts multisampled renderbuffers of a format take (all of
		// them resolve by blitting). Color targets need per-sample shading
		// (`sample` interpolation) too; passes with depth only rasterize
		// per sample.
		let max = gl.get_parameter_i32(glow::MAX_SAMPLES);
		let counts = |format| {
			let mut n = [0];
			gl.get_internal_format_i32_slice(
				glow::RENDERBUFFER,
				format,
				glow::NUM_SAMPLE_COUNTS,
				&mut n,
			);
			let mut list = vec![0; n[0].clamp(0, 16) as usize];
			if !list.is_empty() {
				gl.get_internal_format_i32_slice(glow::RENDERBUFFER, format, glow::SAMPLES, &mut list);
			}
			info::sample_bits(&list, max)
		};
		let color = counts(glow::RGBA8);
		let depth_samples = color & counts(glow::DEPTH_COMPONENT32F);
		let samples = if dialect.per_sample() { color } else { 1 << 1 };
		let max_texture_size = gl
			.get_parameter_i32(glow::MAX_TEXTURE_SIZE)
			.min(gl.get_parameter_i32(glow::MAX_RENDERBUFFER_SIZE))
			.max(1) as u32;
		// The storage blocks a fragment shader reads are among its program's
		// and each takes a binding point.
		let fragment_storage = gl
			.get_parameter_i32(glow::MAX_FRAGMENT_SHADER_STORAGE_BLOCKS)
			.min(gl.get_parameter_i32(glow::MAX_COMBINED_SHADER_STORAGE_BLOCKS))
			.min(gl.get_parameter_i32(glow::MAX_SHADER_STORAGE_BUFFER_BINDINGS))
			.max(0) as u32;
		let caps = Caps {
			max_texture_size,
			max_layers: gl.get_parameter_i32(glow::MAX_ARRAY_TEXTURE_LAYERS).max(1) as u32,
			samples,
			depth_samples,
			// GL cannot ask for memoryless attachments: a tiler's driver may
			// skip a renderbuffer's memory where passes invalidate it, but
			// nothing says it does.
			transient_free: false,
			max_anisotropy: anisotropy.min(f32::from(u16::MAX)) as u16,
			fragment_storage,
			timestamps: timer != Timer::None,
			parallel_pipelines: false,
		};
		let features = Features {
			dialect,
			base_vertex: !es || dialect.es32,
			copy_image: !es || dialect.es32,
			timer,
			anisotropy,
			// Mali's debug entry points are slow (wgpu's GL backend skips
			// them there too).
			labels: cfg!(debug_assertions) && gl.supports_debug() && !renderer.contains("mali"),
			binaries: gl.get_parameter_i32(glow::NUM_PROGRAM_BINARY_FORMATS) > 0,
		};
		(caps, features)
	}
}

/// Logs what `KHR_debug` reports.
fn log_debug_message(source: u32, kind: u32, id: u32, severity: u32, message: &str) {
	match severity {
		glow::DEBUG_SEVERITY_HIGH => tracing::error!(source, kind, id, "GL: {message}"),
		glow::DEBUG_SEVERITY_MEDIUM => tracing::warn!(source, kind, id, "GL: {message}"),
		_ => tracing::debug!(source, kind, id, "GL: {message}"),
	}
}
