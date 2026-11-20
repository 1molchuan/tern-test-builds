//! An open Metal device ([`Device`]): resources, writes, submissions and
//! the state every handle of it shares ([`Shared`]).

use std::{
	fmt,
	sync::{
		Arc,
		atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
	},
};

use objc2::{
	available,
	rc::{Retained, autoreleasepool},
	runtime::ProtocolObject,
};
use objc2_metal::{
	MTLBlitCommandEncoder, MTLBuffer, MTLCommandBuffer, MTLCommandBufferStatus, MTLCommandEncoder,
	MTLCommandQueue, MTLCompareFunction, MTLCounterSamplingPoint, MTLCounterSet,
	MTLDepthStencilDescriptor, MTLDepthStencilState, MTLDevice, MTLDrawable, MTLGPUFamily,
	MTLLanguageVersion, MTLOrigin, MTLResourceOptions, MTLSize,
};
use parking_lot::{Condvar, Mutex};
use smallvec::SmallVec;

use super::{
	Metal, Obj,
	archive::Archive,
	commands::{Commands, Finished},
	done::{self, Done},
	pipeline::{self, Layout, Pipeline, Shader},
	resources::{self, Bindings, Buffer, Sampler, Texture},
	stopwatch::Stopwatch,
	stream::Stream,
	surface::{Drawable, Surface},
	upload::Uploads,
};
use crate::gpu::{
	backend,
	faults::Faults,
	types::{
		Bind, BufferDesc, BufferUses, Caps, Error, Format, LayoutDesc, PipelineDesc, SamplerDesc,
		SurfaceTarget, TextureDesc, TextureWrite,
	},
};

/// Most command buffers made and not yet completed, the queue's limit:
/// past it Metal makes a new one wait for one to complete, which never
/// comes if the waiting thread holds the uncommitted ones. The backend
/// refuses a command buffer past it instead ([`Shared::command_buffer`]).
const MAX_COMMAND_BUFFERS: usize = 4096;

/// An open Metal device. Cloning shares it.
#[derive(Clone)]
pub struct Device {
	shared: Arc<Shared>,
}

impl fmt::Debug for Device {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Device")
			.field("caps", &self.shared.caps)
			.finish_non_exhaustive()
	}
}

/// What the device and every handle of it share.
pub(super) struct Shared {
	pub(super) raw:          Retained<ProtocolObject<dyn MTLDevice>>,
	pub(super) queue:        Retained<ProtocolObject<dyn MTLCommandQueue>>,
	pub(super) caps:         Caps,
	/// The CPU and GPU share memory: resources the CPU writes are read by
	/// the GPU in place.
	pub(super) unified:      bool,
	/// Attachments that are never loaded or stored can have no memory.
	pub(super) memoryless:   bool,
	/// The MSL version shaders are written in and compiled with.
	pub(super) msl:          MTLLanguageVersion,
	pub(super) faults:       Arc<Faults>,
	/// Command buffers committed and not completed. Apart from the rest,
	/// so a completion handler lets go of the device before it says the
	/// buffer completed: once [`Device::wait`] returns, no handler holds
	/// the device, and dropping its last handle drops it there and then
	/// (writing its binary archive).
	pub(super) flight:       Arc<Flight>,
	/// Command buffers made and not yet completed or dropped.
	outstanding:             AtomicUsize,
	failures:                AtomicU64,
	hangs:                   AtomicU64,
	lost:                    AtomicBool,
	lost_reason:             Mutex<Option<String>>,
	/// Buffer and texture writes waiting for the next submission.
	pub(super) uploads:      Mutex<Uploads>,
	/// Serializes queue commits and their cut of pending writes, including
	/// standalone flushes and readbacks.
	submissions:             Mutex<()>,
	/// Depth states by [`pipeline::depth_index`].
	pub(super) depth_states: [Retained<ProtocolObject<dyn MTLDepthStencilState>>; 4],
	/// The counter set pass timestamps sample, where passes sample at their
	/// boundaries.
	pub(super) timestamps:   Option<Retained<ProtocolObject<dyn MTLCounterSet>>>,
	/// Nanoseconds per GPU timestamp tick.
	pub(super) tick_ns:      f64,
	/// Where pipelines are looked up before they compile and kept for the
	/// next launch, when the app named a folder ([`Archive`]).
	pub(super) archive:      Option<Arc<Archive>>,
}

/// The command buffers in flight, which [`Device::wait`] waits out.
#[derive(Default)]
pub(super) struct Flight {
	count: Mutex<u64>,
	idle:  Condvar,
}

impl Flight {
	/// A command buffer is about to be committed.
	pub(super) fn enter(&self) {
		*self.count.lock() += 1;
	}

	/// A command buffer completed.
	pub(super) fn leave(&self) {
		let mut count = self.count.lock();
		*count = count.saturating_sub(1);
		if *count == 0 {
			self.idle.notify_all();
		}
	}

	/// Blocks until every command buffer committed so far completed (and
	/// whatever was committed meanwhile).
	pub(super) fn wait_idle(&self) {
		let mut count = self.count.lock();
		while *count > 0 {
			self.idle.wait(&mut count);
		}
	}
}

/// `MTLCommandBufferErrorTimeout` and `MTLCommandBufferErrorAccessRevoked`:
/// the command buffer ran past the GPU watchdog, or macOS ignores the
/// process's GPU work after it caused too many errors.
const HANG_CODES: [isize; 2] = [2, 4];
/// `MTLCommandBufferErrorOutOfMemory`.
const OUT_OF_MEMORY: isize = 8;
/// `MTLCommandBufferErrorDeviceRemoved`.
const DEVICE_REMOVED: isize = 11;

/// Whether `raw` belongs to `family`, where Metal can tell (macOS 10.15,
/// iOS 13).
fn family(raw: &ProtocolObject<dyn MTLDevice>, family: MTLGPUFamily) -> bool {
	available!(macos = 10.15, ios = 13.0) && raw.supportsFamily(family)
}

/// A depth state comparing with `compare`, writing depth or not.
fn depth_state(
	raw: &ProtocolObject<dyn MTLDevice>,
	compare: MTLCompareFunction,
	write: bool,
) -> Result<Retained<ProtocolObject<dyn MTLDepthStencilState>>, Error> {
	let desc = MTLDepthStencilDescriptor::new();
	desc.setDepthCompareFunction(compare);
	desc.setDepthWriteEnabled(write);
	raw.newDepthStencilStateWithDescriptor(&desc)
		.ok_or_else(|| Error::Device("Metal made no depth state".to_owned()))
}

impl Device {
	/// Opens `raw`.
	pub(super) fn open(
		raw: &Retained<ProtocolObject<dyn MTLDevice>>,
		faults: Arc<Faults>,
	) -> Result<Self, Error> {
		autoreleasepool(|_| {
			let raw = Retained::clone(raw);
			let queue = raw
				.newCommandQueueWithMaxCommandBufferCount(MAX_COMMAND_BUFFERS)
				.ok_or_else(|| Error::Device(format!("{}: no command queue", raw.name())))?;
			// Only macOS has managed storage: the iOS simulator's device,
			// which says it has no unified memory, takes shared buffers too.
			let unified = raw.hasUnifiedMemory() || cfg!(not(target_os = "macos"));
			let memoryless = family(&raw, MTLGPUFamily::Apple1);
			let msl = pipeline::newest_msl(&raw);
			let archive = Archive::open(&raw, msl);
			let samples = [2, 4, 8]
				.into_iter()
				.filter(|&count| raw.supportsTextureSampleCount(count))
				.fold(1 << 1, |bits, count| bits | (1 << count));
			// Apple's feature tables: 32768 texels wide from the Apple10 family
			// (M5, A19), 16384 on every Mac and from the A9, else 8192.
			let max_texture_size = if family(&raw, MTLGPUFamily::Apple10) {
				32768
			} else if cfg!(target_os = "macos") || family(&raw, MTLGPUFamily::Apple3) {
				16384
			} else {
				8192
			};
			let timestamps = timestamp_counters(&raw);
			let caps = Caps {
				max_texture_size,
				max_layers: 2048,
				samples,
				depth_samples: samples,
				transient_free: memoryless,
				max_anisotropy: 16,
				// Storage arrays are buffers of the stage's argument table.
				fragment_storage: u32::from(pipeline::MAX_BUFFERS),
				timestamps: timestamps.is_some(),
				parallel_pipelines: true,
			};
			// Intel GPUs tick at 12 MHz; Apple and AMD GPUs count nanoseconds.
			let tick_ns = if raw.name().to_string().starts_with("Intel") {
				83.333
			} else {
				1.0
			};
			let depth_states = [
				depth_state(&raw, MTLCompareFunction::Less, false)?,
				depth_state(&raw, MTLCompareFunction::Less, true)?,
				depth_state(&raw, MTLCompareFunction::Always, false)?,
				depth_state(&raw, MTLCompareFunction::Always, true)?,
			];
			let shared = Shared {
				raw,
				queue,
				caps,
				unified,
				memoryless,
				msl,
				faults,
				flight: Arc::default(),
				failures: AtomicU64::new(0),
				hangs: AtomicU64::new(0),
				outstanding: AtomicUsize::new(0),
				lost: AtomicBool::new(false),
				lost_reason: Mutex::new(None),
				uploads: Mutex::new(Uploads::default()),
				submissions: Mutex::new(()),
				depth_states,
				timestamps,
				tick_ns,
				archive,
			};
			Ok(Self { shared: Arc::new(shared) })
		})
	}
}

/// The timestamp counter set of `raw`, where passes can sample it at their
/// boundaries (Apple GPUs; macOS 11, iOS 14).
fn timestamp_counters(
	raw: &ProtocolObject<dyn MTLDevice>,
) -> Option<Retained<ProtocolObject<dyn MTLCounterSet>>> {
	if !available!(macos = 11.0, ios = 14.0)
		|| !raw.supportsCounterSampling(MTLCounterSamplingPoint::AtStageBoundary)
	{
		return None;
	}
	// SAFETY: `MTLCommonCounterSetTimestamp` is an immutable string Metal
	// exports.
	let name = unsafe { objc2_metal::MTLCommonCounterSetTimestamp };
	raw.counterSets()?
		.to_vec()
		.into_iter()
		.find(|set| &*set.name() == name)
}

impl Shared {
	/// Commits writes waiting for work that cannot accept their blits.
	/// The caller holds `submissions` through the dependent commits.
	fn flush_uploads(self: &Arc<Self>) -> Result<(), Error> {
		if let Some((buffer, done)) = self.upload_buffer(false)? {
			done::commit(self, &buffer, done);
		}
		Ok(())
	}

	/// Opens the upload prefix of an unencoded buffer, if any. Only the
	/// caller holding `submissions` consumes writes, after choosing which
	/// work comes first on the queue. The caller ends the returned encoder.
	pub(super) fn prepend_uploads(
		&self,
		buffer: &ProtocolObject<dyn MTLCommandBuffer>,
		done: &mut Done,
	) -> Result<Option<Obj<ProtocolObject<dyn MTLBlitCommandEncoder>>>, Error> {
		Self::encode_uploads(&mut self.uploads.lock(), buffer, done)
	}

	/// A standalone buffer for the pending uploads, or an otherwise empty
	/// present. The caller holds `submissions` until it commits.
	fn upload_buffer(&self, present: bool) -> Result<Option<Finished>, Error> {
		let mut uploads = self.uploads.lock();
		if !present && uploads.is_empty() {
			return Ok(None);
		}
		let buffer = self.command_buffer()?;
		let mut done = Done::default();
		match Self::encode_uploads(&mut uploads, &buffer, &mut done) {
			Ok(Some(blit)) => {
				blit.endEncoding();
				if let Some(label) = super::label("stencil writes") {
					buffer.setLabel(Some(&label));
				}
			},
			Ok(None) => {},
			Err(error) => {
				self.release_command_buffer();
				return Err(error);
			},
		}
		Ok(Some((buffer, done)))
	}

	/// Adds a blit encoder with the pending writes, leaving them queued if
	/// Metal could not create its encoder. Does not end the encoder: the
	/// first recorded operation may itself be a blit.
	fn encode_uploads(
		uploads: &mut Uploads,
		buffer: &ProtocolObject<dyn MTLCommandBuffer>,
		done: &mut Done,
	) -> Result<Option<Obj<ProtocolObject<dyn MTLBlitCommandEncoder>>>, Error> {
		if uploads.is_empty() {
			return Ok(None);
		}
		let blit = buffer
			.blitCommandEncoder()
			.ok_or_else(|| Error::Gpu("Metal made no upload encoder".to_owned()))?;
		if let Some(label) = super::label("stencil writes") {
			blit.setLabel(Some(&label));
		}
		done.staged = uploads.encode(&blit);
		Ok(Some(Obj(blit)))
	}

	/// Counts `buffer`, which completed with an error, and raises it.
	pub(super) fn failed(&self, buffer: &ProtocolObject<dyn MTLCommandBuffer>) {
		self.failures.fetch_add(1, Ordering::Relaxed);
		let error = buffer.error();
		let code = error.as_ref().map_or(0, |error| error.code());
		// SAFETY: `MTLCommandBufferErrorDomain` is an immutable string Metal
		// exports.
		let domain = unsafe { objc2_metal::MTLCommandBufferErrorDomain };
		let metal = error
			.as_ref()
			.is_some_and(|error| &*error.domain() == domain);
		if metal && HANG_CODES.contains(&code) {
			self.hangs.fetch_add(1, Ordering::Relaxed);
		}
		let label = buffer.label().map_or_default(|label| label.to_string());
		let message =
			format!("Metal command buffer \"{label}\" failed: {}", done::Described(error.as_deref()));
		if metal && code == DEVICE_REMOVED {
			*self.lost_reason.lock() = Some(message.clone());
			self.lost.store(true, Ordering::Relaxed);
		}
		self.faults.raise(if metal && code == OUT_OF_MEMORY {
			Error::OutOfMemory(message)
		} else {
			Error::Gpu(message)
		});
	}

	/// A new command buffer of the queue, which counts against
	/// [`MAX_COMMAND_BUFFERS`] until it completed ([`done::commit`]) or was
	/// dropped uncommitted ([`Self::release_command_buffer`]). Refused at
	/// the limit rather than waiting for Metal to free one: recorders held
	/// and never submitted would make that wait forever.
	pub(super) fn command_buffer(&self) -> Result<Obj<ProtocolObject<dyn MTLCommandBuffer>>, Error> {
		let outstanding = self.outstanding.fetch_add(1, Ordering::AcqRel);
		if outstanding >= MAX_COMMAND_BUFFERS {
			self.release_command_buffer();
			return Err(Error::Gpu(format!(
				"{outstanding} Metal command buffers outstanding, the queue's limit: recorders must \
				 be submitted or dropped"
			)));
		}
		let made = self.queue.commandBuffer().map(Obj);
		if made.is_none() {
			self.release_command_buffer();
		}
		made.ok_or_else(|| Error::Gpu("Metal made no command buffer".to_owned()))
	}

	/// A command buffer [`Self::command_buffer`] made completed, or went
	/// uncommitted.
	pub(super) fn release_command_buffer(&self) {
		self.outstanding.fetch_sub(1, Ordering::AcqRel);
	}

	/// The storage of buffers the GPU reads and copies write: shared where
	/// the GPU reads system memory in place, managed (a copy in video memory
	/// Metal fills from the contents a buffer is made with) on a discrete
	/// GPU, which only macOS has.
	pub(super) const fn buffer_storage(&self) -> MTLResourceOptions {
		if self.unified {
			MTLResourceOptions::StorageModeShared
		} else {
			MTLResourceOptions::StorageModeManaged
		}
	}
}

impl backend::Device<Metal> for Device {
	fn caps(&self) -> Caps {
		self.shared.caps
	}

	fn texture(&self, desc: &TextureDesc<'_>) -> Result<Texture, Error> {
		autoreleasepool(|_| resources::texture(&self.shared, desc))
	}

	fn sampler(&self, desc: &SamplerDesc<'_>) -> Result<Sampler, Error> {
		autoreleasepool(|_| resources::sampler(&self.shared, desc))
	}

	fn buffer(&self, desc: &BufferDesc<'_>, contents: Option<&[u8]>) -> Result<Buffer, Error> {
		autoreleasepool(|_| resources::buffer(&self.shared, desc, contents))
	}

	fn stream(&self, label: &str, size: u64, _uses: BufferUses) -> Result<Stream, Error> {
		autoreleasepool(|_| Stream::new(&self.shared, label, size))
	}

	fn shader(&self, label: &str, wgsl: &str) -> Result<Shader, Error> {
		Shader::new(label, wgsl)
	}

	fn layout(&self, desc: &LayoutDesc<'_>) -> Result<Layout, Error> {
		Layout::new(desc)
	}

	fn pipeline(&self, desc: &PipelineDesc<'_, Metal>) -> Result<Pipeline, Error> {
		autoreleasepool(|_| Pipeline::new(&self.shared, desc))
	}

	fn bindings(
		&self,
		_layout: &Layout,
		_group: u32,
		binds: &[Bind<'_, Metal>],
	) -> Result<Bindings, Error> {
		Ok(Bindings::new(binds))
	}

	fn write_texture(
		&self,
		texture: &Texture,
		to: &TextureWrite,
		texels: &[u8],
	) -> Result<(), Error> {
		autoreleasepool(|_| {
			self
				.shared
				.uploads
				.lock()
				.write_texture(&self.shared, texture, to, texels)
		})
	}

	fn write_buffer(&self, buffer: &Buffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
		autoreleasepool(|_| {
			self
				.shared
				.uploads
				.lock()
				.write_buffer(&self.shared, buffer, offset, bytes)
		})
	}

	fn commands(&self) -> Result<Commands, Error> {
		Ok(Commands::new(Arc::clone(&self.shared)))
	}

	fn submit(
		&self,
		commands: impl IntoIterator<Item = Commands>,
		present: Option<Drawable>,
	) -> Result<(), Error> {
		autoreleasepool(|_| {
			// Collect outside the queue lock; a caller's iterator can
			// record more commands (or itself submit) while advancing.
			let commands: SmallVec<[Commands; 1]> = commands
				.into_iter()
				.filter(|commands| !commands.is_empty())
				.collect();
			let mut commands = commands.into_iter();
			let shared = &self.shared;
			if let Some(archive) = &shared.archive {
				archive.tick();
			}
			let ordered = shared.submissions.lock();
			// Recorders never own uploads: only submission drains them, in
			// write order, before encoding its actual first recorder. This
			// holds even if workers finish in a different order, an older
			// recorder is dropped/submitted later, or more writes arrived
			// after recording. If the first recorder is already encoded,
			// Metal cannot prepend to it; commit the blits separately.
			let mut last = match commands.next() {
				Some(first) if first.can_prepend() => first.finish(true)?,
				Some(first) => {
					shared.flush_uploads()?;
					first.finish(false)?
				},
				None => shared.upload_buffer(present.is_some())?,
			};
			// Once the next buffer is known, commit the previous one. The
			// last one carries the present.
			for commands in commands {
				match commands.finish(false) {
					Ok(Some(next)) => {
						if let Some((buffer, done)) = last.replace(next) {
							done::commit(shared, &buffer, done);
						}
					},
					Ok(None) => {},
					Err(error) => shared.faults.raise(error),
				}
			}
			let Some((buffer, done)) = last else {
				return Ok(());
			};
			let Some(drawable) = present else {
				done::commit(shared, &buffer, done);
				return Ok(());
			};
			drawable.presented();
			if drawable.layer().presentsWithTransaction() {
				// Inside the Core Animation transaction the window resizes in:
				// the drawable shows with the window's new size.
				done::commit(shared, &buffer, done);
				drop(ordered);
				buffer.waitUntilScheduled();
				drawable.raw().present();
			} else {
				buffer.presentDrawable(drawable.raw());
				done::commit(shared, &buffer, done);
			}
			Ok(())
		})
	}

	fn read_texture(&self, texture: &Texture, rect: [u32; 4]) -> Result<Vec<u8>, Error> {
		autoreleasepool(|_| {
			let shared = &self.shared;
			let [x, y, width, height] = rect;
			if !texture.holds([x, y], [width, height], 0..1, 0) {
				return Err(Error::Gpu(format!("a readback of {rect:?} past the texture")));
			}
			let texel = texture.format().texel_bytes() as usize;
			let row = width as usize * texel;
			// Metal copies rows into a buffer at strides of whole texels; 256
			// suits every format and GPU.
			let stride = row.next_multiple_of(256);
			let len = stride * height as usize;
			let staging = shared
				.raw
				.newBufferWithLength_options(len.max(1), MTLResourceOptions::StorageModeShared)
				.ok_or_else(|| Error::OutOfMemory(format!("readback of {len} bytes")))?;
			let buffer = shared.command_buffer()?;
			let Some(blit) = buffer.blitCommandEncoder() else {
				shared.release_command_buffer();
				return Err(Error::Gpu("Metal made no blit encoder".to_owned()));
			};
			let ordered = shared.submissions.lock();
			let done = Done { staged: shared.uploads.lock().encode(&blit), ..Done::default() };
			// SAFETY: the rect lies inside mip 0 of the texture (checked above),
			// and the buffer holds `height` rows of `stride` bytes.
			unsafe {
				blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
					texture.raw(),
					0,
					0,
					MTLOrigin { x: x as usize, y: y as usize, z: 0 },
					MTLSize { width: width as usize, height: height as usize, depth: 1 },
					&staging,
					0,
					stride,
					len,
				);
			}
			blit.endEncoding();
			done::commit(shared, &buffer, done);
			drop(ordered);
			buffer.waitUntilCompleted();
			if buffer.status() != MTLCommandBufferStatus::Completed {
				return Err(Error::Gpu("the readback's command buffer failed".to_owned()));
			}
			let mut texels = Vec::with_capacity(row * height as usize);
			// SAFETY: the copy completed, and nothing else writes the buffer:
			// its `len` bytes are the texels with their row padding.
			let copied = unsafe {
				std::slice::from_raw_parts(staging.contents().as_ptr().cast::<u8>().cast_const(), len)
			};
			for line in copied.chunks(stride) {
				texels.extend_from_slice(&line[..row]);
			}
			Ok(texels)
		})
	}

	fn stopwatch(&self, laps: u32) -> Option<Stopwatch> {
		let set = self.shared.timestamps.as_ref()?;
		autoreleasepool(|_| Stopwatch::new(&self.shared, set, laps))
			.map_err(|error| self.shared.faults.raise(error))
			.ok()
	}

	fn wait(&self) {
		autoreleasepool(|_| {
			let _ordered = self.shared.submissions.lock();
			if let Err(error) = self.shared.flush_uploads() {
				self.shared.faults.raise(error);
			}
		});
		self.shared.flight.wait_idle();
	}

	fn lost(&self) -> bool {
		self.shared.lost.load(Ordering::Relaxed)
	}

	fn lost_reason(&self) -> Option<String> {
		self.shared.lost_reason.lock().clone()
	}

	fn hangs(&self) -> u64 {
		self.shared.hangs.load(Ordering::Relaxed)
	}

	fn failures(&self) -> u64 {
		self.shared.failures.load(Ordering::Relaxed)
	}

	fn allocated(&self) -> Option<u64> {
		Some(self.shared.raw.currentAllocatedSize() as u64)
	}

	unsafe fn surface(&self, target: SurfaceTarget) -> Result<Surface, Error> {
		let SurfaceTarget::Layer(layer) = target;
		// SAFETY: the caller's contract: `layer` is a live `CAMetalLayer`
		// that outlives the surface.
		unsafe { Surface::new(&self.shared, layer) }
	}
}

#[cfg(all(test, target_os = "macos"))]
mod upload_tests {
	use std::sync::Arc;

	use objc2_metal::MTLCreateSystemDefaultDevice;

	use super::Device;
	use crate::gpu::{
		backend::{Commands as _, Device as _},
		faults::Faults,
		metal::{Commands, Texture},
		types::{Format, TextureCopy, TextureDesc, TextureWrite, Uses},
	};

	const SIZE: [u32; 2] = [2, 1];
	const WRITE: TextureWrite =
		TextureWrite { at: [0, 0], size: SIZE, layer: 0, mip: 0, stride: 8 };
	const RIGHT: TextureWrite = TextureWrite { at: [1, 0], size: [1, 1], stride: 4, ..WRITE };

	fn device() -> Device {
		let raw = MTLCreateSystemDefaultDevice().expect("a Metal device");
		Device::open(&raw, Arc::new(Faults::default())).unwrap()
	}

	fn texture(device: &Device) -> Texture {
		device
			.texture(&TextureDesc::new(
				"upload ordering test",
				Format::Rgba8,
				SIZE,
				Uses::COPY_SRC | Uses::COPY_DST,
			))
			.unwrap()
	}

	fn copy(commands: &mut Commands, src: &Texture, dst: &Texture) {
		commands.copy(&TextureCopy {
			src,
			dst,
			src_at: [0, 0],
			dst_at: [0, 0],
			size: SIZE,
			layers: 1,
		});
	}

	fn pixels(device: &Device, texture: &Texture) -> Vec<u8> {
		device
			.read_texture(texture, [0, 0, SIZE[0], SIZE[1]])
			.unwrap()
	}

	#[test]
	fn dropping_a_recorder_leaves_its_preceding_writes_queued() {
		let device = device();
		let src = texture(&device);
		let dst = texture(&device);
		let mut abandoned = device.commands().unwrap();
		device.write_texture(&src, &WRITE, &[16; 8]).unwrap();
		copy(&mut abandoned, &src, &dst);
		assert!(abandoned.can_prepend(), "observes writes after its creation");
		drop(abandoned);

		let mut next = device.commands().unwrap();
		copy(&mut next, &src, &dst);
		device.write_texture(&src, &RIGHT, &[32; 4]).unwrap();
		device.submit([next], None).unwrap();
		assert_eq!(pixels(&device, &dst), [16, 16, 16, 16, 32, 32, 32, 32]);
	}

	#[test]
	fn submitting_newer_recorders_first_does_not_move_or_replay_writes() {
		let device = device();
		let src = texture(&device);
		let first_dst = texture(&device);
		let second_dst = texture(&device);

		device.write_texture(&src, &WRITE, &[16; 8]).unwrap();
		let mut first = device.commands().unwrap();
		copy(&mut first, &src, &first_dst);
		device.write_texture(&src, &RIGHT, &[32; 4]).unwrap();
		let mut second = device.commands().unwrap();
		copy(&mut second, &src, &second_dst);
		device.submit([second], None).unwrap();
		assert_eq!(pixels(&device, &second_dst), [16, 16, 16, 16, 32, 32, 32, 32]);

		device.write_texture(&src, &WRITE, &[48; 8]).unwrap();
		assert_eq!(pixels(&device, &src), [48; 8], "readback sees pending writes too");
		device.write_texture(&src, &WRITE, &[64; 8]).unwrap();
		device.wait();
		device.submit([first], None).unwrap();
		assert_eq!(pixels(&device, &first_dst), [64; 8]);
	}

	#[test]
	fn writes_after_eager_encoding_still_precede_the_submit() {
		let device = device();
		let src = texture(&device);
		let dst = texture(&device);
		let mut commands = device.commands().unwrap();
		copy(&mut commands, &src, &dst);
		assert!(!commands.can_prepend(), "no writes were waiting at record time");

		device.write_texture(&src, &WRITE, &[128; 8]).unwrap();
		device.submit([commands], None).unwrap();
		assert_eq!(pixels(&device, &dst), [128; 8]);
	}
}

/// Texel format of Metal's pixel format: what the backend makes.
pub(super) const fn texel(format: Format) -> objc2_metal::MTLPixelFormat {
	use objc2_metal::MTLPixelFormat as F;
	match format {
		Format::Rgba8 => F::RGBA8Unorm,
		Format::Bgra8 => F::BGRA8Unorm,
		Format::R8 => F::R8Unorm,
		Format::Rgba32F => F::RGBA32Float,
		Format::Depth32F => F::Depth32Float,
	}
}
