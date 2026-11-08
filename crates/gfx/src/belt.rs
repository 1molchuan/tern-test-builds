//! Mapped staging memory a canvas's uploads go through ([`Belt`]).

use std::sync::Arc;

use parking_lot::Mutex;

/// Smallest staging chunk a [`Belt`] creates; larger ones are powers of two,
/// so a plan's growing uploads settle on a few sizes.
const CHUNK: u64 = 64 << 10;

/// Alignment of a write within a chunk (`wgpu::MAP_ALIGNMENT`, which covers
/// `wgpu::COPY_BUFFER_ALIGNMENT`).
const ALIGN: u64 = wgpu::MAP_ALIGNMENT;

/// Chunks the GPU finished copying from, each with its size: `None` for one
/// that failed to map (such as on a lost device), which is gone.
type Returned = Arc<Mutex<Vec<(u64, Option<wgpu::Buffer>)>>>;

/// A mapped staging buffer and how much of it this submission's writes took.
#[derive(Debug)]
struct Chunk {
	buffer: wgpu::Buffer,
	used:   u64,
}

/// Reused staging buffers for one canvas's uploads, like
/// [`wgpu::util::StagingBelt`], that know their size ([`Self::bytes`]) and
/// let go of what they keep ([`Self::trim`]): a canvas that stops planning
/// holds no staging memory. Writes share a chunk until it is full; a chunk
/// written for a submission is mapped again once the GPU has copied out of
/// it, then serves the next writes.
#[derive(Debug)]
pub struct Belt {
	device: wgpu::Device,
	/// Mapped chunks no write took since they came back.
	free:   Vec<Chunk>,
	/// Chunks written since the last [`Self::finish`].
	active: Vec<Chunk>,
	/// Chunks the GPU finished copying from, mapped again.
	back:   Returned,
	/// Bytes of every chunk it owns: free, active and in flight.
	bytes:  u64,
}

impl Belt {
	pub(crate) fn new(device: wgpu::Device) -> Self {
		Self { device, free: Vec::new(), active: Vec::new(), back: Arc::default(), bytes: 0 }
	}

	/// Stages `size` bytes for `target` at offset 0: records their copy into
	/// `encoder` and returns the mapped memory to write them into, which
	/// must be dropped before [`Self::finish`]. `None` when no chunk could
	/// take them: the GPU ran out of memory for a new one (its buffer is
	/// invalid), or the device is lost; nothing is copied then.
	pub(crate) fn write(
		&mut self,
		encoder: &mut wgpu::CommandEncoder,
		target: &wgpu::Buffer,
		size: wgpu::BufferSize,
	) -> Option<wgpu::BufferViewMut> {
		let size = size.get();
		let fits = |c: &Chunk| c.used.next_multiple_of(ALIGN) + size <= c.buffer.size();
		let i = if let Some(i) = self.active.iter().position(fits) {
			i
		} else {
			self.receive();
			let chunk = match self.free.iter().position(fits) {
				Some(i) => self.free.swap_remove(i),
				None => self.chunk(size),
			};
			self.active.push(chunk);
			self.active.len() - 1
		};
		let chunk = &mut self.active[i];
		let at = chunk.used.next_multiple_of(ALIGN);
		let Ok(view) = chunk.buffer.slice(at..at + size).get_mapped_range_mut() else {
			let gone = self.active.swap_remove(i);
			self.bytes -= gone.buffer.size();
			return None;
		};
		chunk.used = at + size;
		encoder.copy_buffer_to_buffer(&chunk.buffer, at, target, 0, size);
		Some(view)
	}

	/// A new mapped chunk for a `size`-byte write; free chunks too small for
	/// it are let go (the plans they served have grown).
	fn chunk(&mut self, size: u64) -> Chunk {
		let small: u64 = self
			.free
			.extract_if(.., |c| c.buffer.size() < size)
			.map(|c| c.buffer.size())
			.sum();
		self.bytes -= small;
		let len = size.max(CHUNK).next_power_of_two();
		self.bytes += len;
		let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
			label:              Some("stencil staging"),
			size:               len,
			usage:              wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
			mapped_at_creation: true,
		});
		Chunk { buffer, used: 0 }
	}

	/// Closes this submission's writes: their chunks are unmapped and mapped
	/// again once `encoder`'s submission completes, then reused. `encoder`
	/// must be submitted.
	pub(crate) fn finish(&mut self, encoder: &wgpu::CommandEncoder) {
		for chunk in self.active.drain(..) {
			chunk.buffer.unmap();
			let back = Arc::clone(&self.back);
			let buffer = chunk.buffer.clone();
			encoder.map_buffer_on_submit(&chunk.buffer, wgpu::MapMode::Write, .., move |mapped| {
				let size = buffer.size();
				back.lock().push((size, mapped.is_ok().then_some(buffer)));
			});
		}
	}

	/// Moves the chunks the GPU is done with to `free`.
	fn receive(&mut self) {
		for (size, buffer) in self.back.lock().drain(..) {
			match buffer {
				Some(buffer) => self.free.push(Chunk { buffer, used: 0 }),
				None => self.bytes -= size,
			}
		}
	}

	/// Lets go of the chunks no submission holds: for a canvas that stopped
	/// planning. Chunks still in flight go at the next trim.
	pub(crate) fn trim(&mut self) {
		self.receive();
		self.bytes -= self.free.drain(..).map(|c| c.buffer.size()).sum::<u64>();
	}

	/// Bytes of the staging memory it holds.
	pub(crate) const fn bytes(&self) -> u64 {
		self.bytes
	}
}
