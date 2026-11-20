//! A recorder ([`Commands`]): one Metal command buffer, encoded as the
//! front records unless uploads are waiting to precede it.

use std::{fmt, ops::Range, ptr::NonNull, sync::Arc};

use objc2::runtime::ProtocolObject;
use objc2_metal::{
	MTLBlitCommandEncoder, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder,
	MTLCounterDontSample, MTLCullMode, MTLIndexType, MTLLoadAction, MTLOrigin,
	MTLRenderCommandEncoder, MTLRenderPassDescriptor, MTLSamplerState, MTLScissorRect, MTLSize,
	MTLStoreAction, MTLViewport, MTLWinding,
};
use smallvec::SmallVec;

use super::{
	Metal, Obj,
	device::Shared,
	done::Done,
	pipeline::{FRAGMENT, MAX_BUFFERS, Pipeline, Placed, SizedArrays, Table, VERTEX, vertex_slot},
	resources::{Bindings, Bound, Buffer, Texture},
	stopwatch::Stamped,
};
use crate::gpu::{
	backend::{self, Commands as _},
	types::{Error, Load, MAX_DYNAMIC, MAX_GROUPS, PassDesc, Stamp, Store, TextureCopy},
};

/// Textures of a stage's argument table the encoder state tracks.
const TEXTURES: usize = 31;
/// Samplers of a stage's argument table.
const SAMPLERS: usize = 16;

/// A recorder sharing one Metal command buffer across passes and copies.
///
/// If uploads are pending at its first command, native encoding waits for
/// submission to settle which command buffer the uploads go in.
pub struct Commands {
	shared:   Arc<Shared>,
	buffer:   Option<Obj<ProtocolObject<dyn MTLCommandBuffer>>>,
	render:   Option<Obj<ProtocolObject<dyn MTLRenderCommandEncoder>>>,
	blit:     Option<Obj<ProtocolObject<dyn MTLBlitCommandEncoder>>>,
	/// The descriptor every pass begins from, emptied of its resources
	/// once its encoder copied it.
	pass:     Option<Obj<MTLRenderPassDescriptor>>,
	/// What the buffer's completion settles.
	done:     Done,
	/// Commands waiting for native encoding, if uploads preceded recording.
	deferred: Option<Box<Recorded>>,
	/// The draw state of the pass being encoded.
	state:    Box<State>,
}

impl fmt::Debug for Commands {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Commands")
			.field("buffer", &self.buffer)
			.field("in_pass", &self.render.is_some())
			.field("deferred", &self.deferred.is_some())
			.finish_non_exhaustive()
	}
}

/// A finished command buffer and what its completion settles.
pub(super) type Finished = (Obj<ProtocolObject<dyn MTLCommandBuffer>>, Done);

/// Commands with owned resources, but no Metal encoders yet. Pass and copy
/// descriptors live off the main list so the frequent draw and bind ops
/// do not pay for their size.
#[derive(Default)]
struct Recorded {
	ops:    Vec<Op>,
	passes: Vec<RecordedPass>,
	copies: Vec<RecordedCopy>,
	/// Stream buffers as of each bind; indices into `Commands::done.held`.
	slabs:  Vec<usize>,
}

enum Op {
	BeginPass(usize),
	EndPass,
	Viewport([f32; 4]),
	Scissor([u32; 4]),
	Pipeline(Pipeline),
	Bind(u32, Bindings, [u32; MAX_DYNAMIC], usize),
	Vertices(u32, Buffer, u64),
	Indices(Buffer, u64),
	Draw(Range<u32>, Range<u32>),
	DrawIndexed(Range<u32>, i32, Range<u32>),
	Copy(usize),
}

struct RecordedPass {
	label:   Box<str>,
	color:   Texture,
	resolve: Option<Texture>,
	depth:   Option<Texture>,
	load:    Load,
	store:   Store,
	area:    Option<[u32; 4]>,
	stamp:   Option<Stamped>,
}

struct RecordedCopy {
	src:    Texture,
	src_at: [u32; 2],
	dst:    Texture,
	dst_at: [u32; 2],
	size:   [u32; 2],
	layers: u32,
}

impl Recorded {
	/// Materializes the recording after submission has supplied a buffer
	/// with the queue's uploads already encoded before it if needed.
	fn encode(self, commands: &mut Commands) {
		let Self { ops, passes, copies, slabs } = self;
		for op in ops {
			match op {
				Op::BeginPass(i) => {
					let pass = &passes[i];
					commands.begin_pass(&PassDesc {
						label:   &pass.label,
						color:   &pass.color,
						resolve: pass.resolve.as_ref(),
						depth:   pass.depth.as_ref(),
						load:    pass.load,
						store:   pass.store,
						area:    pass.area,
						stamp:   pass.stamp.as_ref().map(|stamp| Stamp {
							watch: &stamp.watch,
							lap:   stamp.lap,
							begin: stamp.begin,
							end:   stamp.end,
						}),
					});
				},
				Op::EndPass => commands.end_pass(),
				Op::Viewport(viewport) => commands.viewport(viewport),
				Op::Scissor(scissor) => commands.scissor(scissor),
				Op::Pipeline(pipeline) => commands.pipeline(&pipeline),
				Op::Bind(group, bindings, offsets, at) => {
					commands.bind_now(group, &bindings, &offsets, Some(&slabs[at..]));
				},
				Op::Vertices(slot, buffer, offset) => commands.vertices(slot, &buffer, offset),
				Op::Indices(buffer, offset) => commands.indices(&buffer, offset),
				Op::Draw(vertices, instances) => commands.draw(vertices, instances),
				Op::DrawIndexed(indices, base, instances) => {
					commands.draw_indexed(indices, base, instances);
				},
				Op::Copy(i) => {
					let copy = &copies[i];
					commands.copy_now(&TextureCopy {
						src:    &copy.src,
						src_at: copy.src_at,
						dst:    &copy.dst,
						dst_at: copy.dst_at,
						size:   copy.size,
						layers: copy.layers,
					});
				},
			}
		}
	}
}

type SizeWords = SmallVec<[u32; 8]>;

/// Per-stage sizes bytes still present in the encoder's argument table.
struct Sizes {
	/// Whether a draw must check the sizes required by its pipeline.
	dirty:  bool,
	/// The bindings that supply the byte lengths for each group.
	groups: [Option<Bindings>; MAX_GROUPS],
	last:   [Option<(u8, SizeWords)>; 2],
}

impl Sizes {
	const EMPTY: Self =
		Self { dirty: false, groups: [const { None }; MAX_GROUPS], last: [None, None] };

	fn pipeline(
		&mut self,
		previous: Option<&[Option<SizedArrays>; 2]>,
		next: &[Option<SizedArrays>; 2],
	) {
		if !self.dirty {
			self.dirty = [VERTEX, FRAGMENT].into_iter().any(|stage| {
				next[stage].is_some() && previous.is_none_or(|old| old[stage] != next[stage])
			});
		}
	}

	fn bind(&mut self, group: u32, bindings: &Bindings, used_groups: u8) {
		let Some(set) = self.groups.get_mut(group as usize) else {
			return;
		};
		// The slices point into the shared Arc, so equality here is identity,
		// not a comparison of entries. Dynamic offsets do not change sizes.
		if set
			.as_ref()
			.is_some_and(|set| std::ptr::eq(set.entries(), bindings.entries()))
		{
			return;
		}
		// Keep even an unused group for a later pipeline with the same layout.
		*set = Some(bindings.clone());
		self.dirty |= used_groups & (1 << group) != 0;
	}

	fn overwrite(&mut self, stage: usize, slot: usize) {
		let last = &mut self.last[stage];
		if last
			.as_ref()
			.is_some_and(|(at, _)| usize::from(*at) == slot)
		{
			*last = None;
			self.dirty = true;
		}
	}

	fn upload(&mut self, stage: usize, slot: u8, values: SizeWords) -> Option<&[u32]> {
		let last = &mut self.last[stage];
		if last
			.as_ref()
			.is_some_and(|(at, words)| *at == slot && *words == values)
		{
			return None;
		}
		Some(last.insert((slot, values)).1.as_slice())
	}
}

/// What a pass has set, so a bind sets only what changed.
struct State {
	pipeline: Option<Pipeline>,
	cull:     Option<MTLCullMode>,
	sizes:    Sizes,
	/// Per stage and buffer slot: the buffer's address and the offset set.
	buffers:  [[(usize, usize); MAX_BUFFERS as usize]; 2],
	/// Per stage and texture slot: the texture's address.
	textures: [[usize; TEXTURES]; 2],
	/// Per stage and sampler slot: the sampler's address.
	samplers: [[usize; SAMPLERS]; 2],
	/// The index buffer and the offset of index 0.
	index:    Option<(Buffer, u64)>,
}

impl State {
	const EMPTY: Self = Self {
		pipeline: None,
		cull:     None,
		sizes:    Sizes::EMPTY,
		buffers:  [[(0, 0); MAX_BUFFERS as usize]; 2],
		textures: [[0; TEXTURES]; 2],
		samplers: [[0; SAMPLERS]; 2],
		index:    None,
	};

	/// Sets `buffer` at `offset` in slot `slot` of `stage`'s table, unless
	/// it is there: only the offset when the buffer is.
	fn buffer(
		&mut self,
		render: &ProtocolObject<dyn MTLRenderCommandEncoder>,
		stage: usize,
		slot: usize,
		buffer: &ProtocolObject<dyn MTLBuffer>,
		offset: usize,
	) {
		let addr = std::ptr::from_ref(buffer).cast::<()>() as usize;
		let set = &mut self.buffers[stage][slot];
		if *set == (addr, offset) {
			return;
		}
		// SAFETY: the slot is inside the table, and the front keeps offsets
		// inside their buffers. The encoder retains the buffer, so an
		// address in the table is not reused by another buffer this pass.
		unsafe {
			match (stage, set.0 == addr) {
				(VERTEX, true) => render.setVertexBufferOffset_atIndex(offset, slot),
				(VERTEX, false) => render.setVertexBuffer_offset_atIndex(Some(buffer), offset, slot),
				(_, true) => render.setFragmentBufferOffset_atIndex(offset, slot),
				(_, false) => render.setFragmentBuffer_offset_atIndex(Some(buffer), offset, slot),
			}
		}
		*set = (addr, offset);
		self.sizes.overwrite(stage, slot);
	}

	/// Sets `texture` in slot `slot` of `stage`'s table, unless it is there.
	fn texture(
		&mut self,
		render: &ProtocolObject<dyn MTLRenderCommandEncoder>,
		stage: usize,
		slot: usize,
		texture: &Texture,
	) {
		let set = &mut self.textures[stage][slot];
		if *set == texture.addr() {
			return;
		}
		*set = texture.addr();
		// SAFETY: the slot is inside the table; the encoder retains the
		// texture.
		unsafe {
			if stage == VERTEX {
				render.setVertexTexture_atIndex(Some(texture.raw()), slot);
			} else {
				render.setFragmentTexture_atIndex(Some(texture.raw()), slot);
			}
		}
	}

	/// Sets `sampler` in slot `slot` of `stage`'s table, unless it is there.
	fn sampler(
		&mut self,
		render: &ProtocolObject<dyn MTLRenderCommandEncoder>,
		stage: usize,
		slot: usize,
		sampler: &ProtocolObject<dyn MTLSamplerState>,
	) {
		let addr = std::ptr::from_ref(sampler).cast::<()>() as usize;
		let set = &mut self.samplers[stage][slot];
		if *set == addr {
			return;
		}
		*set = addr;
		// SAFETY: the slot is inside the table; the encoder retains the
		// sampler.
		unsafe {
			if stage == VERTEX {
				render.setVertexSamplerState_atIndex(Some(sampler), slot);
			} else {
				render.setFragmentSamplerState_atIndex(Some(sampler), slot);
			}
		}
	}

	/// Sets each stage's sizes buffer: the bytes bound for each
	/// runtime-sized array its function reads.
	fn sizes(&mut self, render: &ProtocolObject<dyn MTLRenderCommandEncoder>) {
		if !std::mem::take(&mut self.sizes.dirty) {
			return;
		}
		let Some(pipeline) = &self.pipeline else {
			return;
		};
		for (stage, arrays) in pipeline.piped().sized.iter().enumerate() {
			let Some(SizedArrays { slot, entries }) = arrays else {
				continue;
			};
			let values = entries
				.iter()
				.map(|&(group, entry)| {
					self.sizes.groups[usize::from(group)]
						.as_ref()
						.and_then(|bindings| bindings.entries().get(usize::from(entry)))
						.map_or(0, |bound| bound.size().min(u64::from(u32::MAX)) as u32)
				})
				.collect();
			let Some(sizes) = self.sizes.upload(stage, *slot, values) else {
				continue;
			};
			let bytes = NonNull::from(sizes).cast();
			let len = size_of_val(sizes);
			let slot = usize::from(*slot);
			// SAFETY: `len` bytes at `bytes`, which Metal copies, into a slot
			// inside the table (well under the 4 KiB `setBytes` takes).
			unsafe {
				if stage == VERTEX {
					render.setVertexBytes_length_atIndex(bytes, len, slot);
				} else {
					render.setFragmentBytes_length_atIndex(bytes, len, slot);
				}
			}
			// This slot holds bytes rather than the buffer previously bound.
			self.buffers[stage][slot] = (0, 0);
		}
	}
}

impl Commands {
	/// An empty recorder.
	pub(super) fn new(shared: Arc<Shared>) -> Self {
		Self {
			shared,
			buffer: None,
			render: None,
			blit: None,
			pass: None,
			done: Done::default(),
			deferred: None,
			state: Box::new(State::EMPTY),
		}
	}

	/// Chooses how to encode at the first pass or copy, not at recorder
	/// creation: writes can arrive in between. Merely observing uploads
	/// never reserves them; a recorder can be dropped or submitted after
	/// any other recorder regardless of recording order.
	fn record(&mut self) -> Option<&mut Recorded> {
		if self.buffer.is_none() && self.deferred.is_none() && !self.shared.uploads.lock().is_empty()
		{
			self.deferred = Some(Box::default());
		}
		self.deferred.as_deref_mut()
	}

	/// Whether this recorder has any work to submit.
	pub(super) const fn is_empty(&self) -> bool {
		self.buffer.is_none() && self.deferred.is_none()
	}

	/// Whether uploads can still be prepended to this recorder.
	pub(super) const fn can_prepend(&self) -> bool {
		self.deferred.is_some()
	}

	/// Its command buffer, made now if it has none; `None` (raised) when
	/// Metal makes none.
	fn buffer(&mut self) -> Option<&ProtocolObject<dyn MTLCommandBuffer>> {
		if self.buffer.is_none() {
			match self.shared.command_buffer() {
				Ok(buffer) => self.buffer = Some(buffer),
				Err(error) => self.shared.faults.raise(error),
			}
		}
		self.buffer.as_deref()
	}

	/// Ends the blit encoder, if one is open.
	fn end_blit(&mut self) {
		if let Some(blit) = self.blit.take() {
			blit.endEncoding();
		}
	}

	/// Its command buffer and completion state, materialized where needed.
	/// Only the first recorder in a submission may be asked to prepend the
	/// queue's pending uploads.
	pub(super) fn finish(mut self, prepend: bool) -> Result<Option<Finished>, Error> {
		if let Some(recorded) = self.deferred.take() {
			let buffer = self.shared.command_buffer()?;
			if prepend {
				match self.shared.prepend_uploads(&buffer, &mut self.done) {
					Ok(blit) => self.blit = blit,
					Err(error) => {
						self.shared.release_command_buffer();
						return Err(error);
					},
				}
			}
			self.buffer = Some(buffer);
			recorded.encode(&mut self);
		}
		self.end_pass_encoder();
		self.end_blit();
		Ok(self
			.buffer
			.take()
			.map(|buffer| (buffer, std::mem::take(&mut self.done))))
	}

	/// Ends the render encoder, if one is open, and forgets its state.
	fn end_pass_encoder(&mut self) {
		if let Some(render) = self.render.take() {
			render.endEncoding();
		}
		*self.state = State::EMPTY;
	}
}

impl Drop for Commands {
	fn drop(&mut self) {
		// Metal requires encoders ended before their command buffer goes.
		self.end_pass_encoder();
		self.end_blit();
		// Unsubmitted (`finish` takes a submitted one).
		if self.buffer.is_some() {
			self.shared.release_command_buffer();
		}
	}
}

/// The store action of a color attachment kept or discarded, resolved or
/// not.
const fn store_action(store: Store, resolve: bool) -> MTLStoreAction {
	match (store, resolve) {
		(Store::Store, false) => MTLStoreAction::Store,
		(Store::Store, true) => MTLStoreAction::StoreAndMultisampleResolve,
		(Store::Discard, false) => MTLStoreAction::DontCare,
		(Store::Discard, true) => MTLStoreAction::MultisampleResolve,
	}
}

impl backend::Commands<Metal> for Commands {
	fn begin_pass(&mut self, desc: &PassDesc<'_, Metal>) {
		if let Some(recorded) = self.record() {
			recorded.ops.push(Op::BeginPass(recorded.passes.len()));
			recorded.passes.push(RecordedPass {
				label:   desc.label.into(),
				color:   desc.color.clone(),
				resolve: desc.resolve.cloned(),
				depth:   desc.depth.cloned(),
				load:    desc.load,
				store:   desc.store,
				area:    desc.area,
				stamp:   desc.stamp.map(|stamp| Stamped {
					watch: stamp.watch.clone(),
					lap:   stamp.lap,
					begin: stamp.begin,
					end:   stamp.end,
				}),
			});
			return;
		}
		self.end_blit();
		let raw = Obj::clone(
			self
				.pass
				.get_or_insert_with(|| Obj(MTLRenderPassDescriptor::new())),
		);
		// SAFETY: attachment 0 exists on every device.
		let color = unsafe { raw.colorAttachments().objectAtIndexedSubscript(0) };
		color.setTexture(Some(desc.color.raw()));
		match desc.load {
			Load::Clear([red, green, blue, alpha]) => {
				color.setLoadAction(MTLLoadAction::Clear);
				color.setClearColor(MTLClearColor {
					red:   f64::from(red),
					green: f64::from(green),
					blue:  f64::from(blue),
					alpha: f64::from(alpha),
				});
			},
			Load::Load => color.setLoadAction(MTLLoadAction::Load),
		}
		if let Some(resolve) = desc.resolve {
			color.setResolveTexture(Some(resolve.raw()));
		}
		color.setStoreAction(store_action(desc.store, desc.resolve.is_some()));
		let depth = desc.depth.map(|depth| {
			let attachment = raw.depthAttachment();
			attachment.setTexture(Some(depth.raw()));
			attachment.setLoadAction(MTLLoadAction::Clear);
			attachment.setClearDepth(1.0);
			attachment.setStoreAction(MTLStoreAction::DontCare);
			attachment
		});
		let samples = desc.stamp.map(|stamp| {
			// SAFETY: attachment 0 exists wherever counters are sampled.
			let samples = unsafe { raw.sampleBufferAttachments().objectAtIndexedSubscript(0) };
			// SAFETY: the indices are inside the stopwatch's buffer (two per lap).
			unsafe {
				samples.setSampleBuffer(Some(stamp.watch.samples()));
				let index = 2 * stamp.lap as usize;
				samples.setStartOfVertexSampleIndex(if stamp.begin {
					index
				} else {
					MTLCounterDontSample
				});
				samples.setEndOfVertexSampleIndex(MTLCounterDontSample);
				samples.setStartOfFragmentSampleIndex(MTLCounterDontSample);
				samples.setEndOfFragmentSampleIndex(if stamp.end {
					index + 1
				} else {
					MTLCounterDontSample
				});
			}
			self.done.stamps.push(Stamped {
				watch: stamp.watch.clone(),
				lap:   stamp.lap,
				begin: stamp.begin,
				end:   stamp.end,
			});
			samples
		});
		let render = self
			.buffer()
			.and_then(|buffer| buffer.renderCommandEncoderWithDescriptor(&raw));
		// The encoder copied the descriptor. Clear only the attachments this
		// pass used, so the descriptor keeps no resources alive and does not
		// touch its lazily created depth or sample attachments when unused.
		color.setTexture(None);
		if desc.resolve.is_some() {
			color.setResolveTexture(None);
		}
		if let Some(depth) = depth {
			depth.setTexture(None);
		}
		if let Some(samples) = samples {
			samples.setSampleBuffer(None);
			// SAFETY: neither stage should sample without a sample buffer.
			unsafe {
				samples.setStartOfVertexSampleIndex(MTLCounterDontSample);
				samples.setEndOfFragmentSampleIndex(MTLCounterDontSample);
			}
		}
		let Some(render) = render else {
			if self.buffer.is_none() {
				return;
			}
			self
				.shared
				.faults
				.raise(crate::gpu::types::Error::Gpu(format!(
					"pass {}: Metal made no render encoder",
					desc.label
				)));
			return;
		};
		if let Some(label) = super::label(desc.label) {
			render.setLabel(Some(&label));
		}
		render.setFrontFacingWinding(MTLWinding::CounterClockwise);
		if let Some([x, y, width, height]) = desc.area {
			render.setScissorRect(MTLScissorRect {
				x:      x as usize,
				y:      y as usize,
				width:  width as usize,
				height: height as usize,
			});
		}
		*self.state = State::EMPTY;
		self.render = Some(Obj(render));
	}

	fn end_pass(&mut self) {
		if let Some(recorded) = &mut self.deferred {
			recorded.ops.push(Op::EndPass);
		} else {
			self.end_pass_encoder();
		}
	}

	fn viewport(&mut self, viewport: [f32; 4]) {
		if let Some(recorded) = &mut self.deferred {
			recorded.ops.push(Op::Viewport(viewport));
			return;
		}
		let [x, y, width, height] = viewport;
		if let Some(render) = &self.render {
			render.setViewport(MTLViewport {
				originX: f64::from(x),
				originY: f64::from(y),
				width:   f64::from(width),
				height:  f64::from(height),
				znear:   0.0,
				zfar:    1.0,
			});
		}
	}

	fn scissor(&mut self, scissor: [u32; 4]) {
		if let Some(recorded) = &mut self.deferred {
			recorded.ops.push(Op::Scissor(scissor));
			return;
		}
		let [x, y, width, height] = scissor;
		if let Some(render) = &self.render {
			render.setScissorRect(MTLScissorRect {
				x:      x as usize,
				y:      y as usize,
				width:  width as usize,
				height: height as usize,
			});
		}
	}

	fn pipeline(&mut self, pipeline: &Pipeline) {
		if let Some(recorded) = &mut self.deferred {
			recorded.ops.push(Op::Pipeline(pipeline.clone()));
			return;
		}
		let Some(render) = &self.render else {
			return;
		};
		if self
			.state
			.pipeline
			.as_ref()
			.is_some_and(|set| set.same(pipeline))
		{
			return;
		}
		let piped = pipeline.piped();
		let previous = self.state.pipeline.as_ref().map(Pipeline::piped);
		render.setRenderPipelineState(&piped.state);
		if self.state.cull != Some(piped.cull) {
			render.setCullMode(piped.cull);
			self.state.cull = Some(piped.cull);
		}
		// The front admits only pipelines matching this pass's depth attachment.
		if let Some(depth) = piped.depth.as_deref()
			&& !previous
				.and_then(|old| old.depth.as_deref())
				.is_some_and(|old| std::ptr::eq(old, depth))
		{
			render.setDepthStencilState(Some(depth));
		}
		self
			.state
			.sizes
			.pipeline(previous.map(|old| &old.sized), &piped.sized);
		self.state.pipeline = Some(pipeline.clone());
	}

	fn bind(&mut self, group: u32, bindings: &Bindings, offsets: &[u32]) {
		if let Some(recorded) = &mut self.deferred {
			let start = recorded.slabs.len();
			// A stream can advance before submission. Hold its current slab
			// now, exactly as the eager bind does, through completion.
			for entry in bindings.entries() {
				if let Bound::Stream { stream, .. } = entry {
					recorded.slabs.push(self.done.hold(stream.get()));
				}
			}
			let mut fixed = [0; MAX_DYNAMIC];
			for (slot, &offset) in fixed.iter_mut().zip(offsets) {
				*slot = offset;
			}
			recorded
				.ops
				.push(Op::Bind(group, bindings.clone(), fixed, start));
		} else {
			self.bind_now(group, bindings, offsets, None);
		}
	}

	fn vertices(&mut self, slot: u32, buffer: &Buffer, offset: u64) {
		if let Some(recorded) = &mut self.deferred {
			recorded
				.ops
				.push(Op::Vertices(slot, buffer.clone(), offset));
			return;
		}
		if let Some(render) = self.render.as_deref() {
			self
				.state
				.buffer(render, VERTEX, vertex_slot(slot), buffer.raw(), offset as usize);
		}
	}

	fn indices(&mut self, buffer: &Buffer, offset: u64) {
		if let Some(recorded) = &mut self.deferred {
			recorded.ops.push(Op::Indices(buffer.clone(), offset));
			return;
		}
		self.state.index = Some((buffer.clone(), offset));
	}

	fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
		if let Some(recorded) = &mut self.deferred {
			recorded.ops.push(Op::Draw(vertices, instances));
			return;
		}
		let Some(render) = &self.render else {
			return;
		};
		let Some(pipeline) = &self.state.pipeline else {
			return;
		};
		let primitive = pipeline.piped().primitive;
		self.state.sizes(render);
		let (start, count) = (vertices.start as usize, vertices.len());
		let (base, instance_count) = (instances.start as usize, instances.len());
		// SAFETY: the front draws only with complete state: a pipeline, every
		// group and vertex buffer it reads, within their buffers.
		unsafe {
			if base == 0 {
				render.drawPrimitives_vertexStart_vertexCount_instanceCount(
					primitive,
					start,
					count,
					instance_count,
				);
			} else {
				render.drawPrimitives_vertexStart_vertexCount_instanceCount_baseInstance(
					primitive,
					start,
					count,
					instance_count,
					base,
				);
			}
		}
	}

	fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
		if let Some(recorded) = &mut self.deferred {
			recorded
				.ops
				.push(Op::DrawIndexed(indices, base_vertex, instances));
			return;
		}
		let (Some(render), Some(pipeline), Some((buffer, offset))) =
			(&self.render, &self.state.pipeline, &self.state.index)
		else {
			return;
		};
		let primitive = pipeline.piped().primitive;
		let (buffer, offset) = (buffer.clone(), *offset);
		self.state.sizes(render);
		let first = offset as usize + indices.start as usize * size_of::<u32>();
		// SAFETY: as for `draw`; the indices lie inside the index buffer.
		unsafe {
			render
				.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount_baseVertex_baseInstance(
					primitive,
					indices.len(),
					MTLIndexType::UInt32,
					buffer.raw(),
					first,
					instances.len(),
					base_vertex as isize,
					instances.start as usize,
				);
		}
	}

	fn copy(&mut self, copy: &TextureCopy<'_, Metal>) {
		let layers = 0..copy.layers;
		if !copy.src.holds(copy.src_at, copy.size, layers.clone(), 0)
			|| !copy.dst.holds(copy.dst_at, copy.size, layers, 0)
			|| copy.src.format() != copy.dst.format()
		{
			self.shared.faults.raise(crate::gpu::types::Error::Gpu(
				"a texture copy past a texture or between formats".to_owned(),
			));
			return;
		}
		if let Some(recorded) = self.record() {
			recorded.ops.push(Op::Copy(recorded.copies.len()));
			recorded.copies.push(RecordedCopy {
				src:    copy.src.clone(),
				src_at: copy.src_at,
				dst:    copy.dst.clone(),
				dst_at: copy.dst_at,
				size:   copy.size,
				layers: copy.layers,
			});
		} else {
			self.copy_now(copy);
		}
	}
}

impl Commands {
	/// Binds live stream slabs for eager encoding or the snapshots from
	/// each bind when replaying.
	fn bind_now(
		&mut self,
		group: u32,
		bindings: &Bindings,
		offsets: &[u32],
		slabs: Option<&[usize]>,
	) {
		let mut slabs = slabs.map(<[usize]>::iter);
		let Self { render, state, done, .. } = self;
		let Some(render) = render.as_deref() else {
			return;
		};
		let Some(pipeline) = state.pipeline.clone() else {
			return;
		};
		let piped = pipeline.piped();
		let Some(entries) = piped.slots.groups.get(group as usize) else {
			return;
		};
		let mut dynamic = offsets.iter();
		for (placed, bound) in entries.iter().zip(bindings.entries()) {
			let &Placed { table, dynamic: is_dynamic, at, .. } = placed;
			let extra = if is_dynamic {
				dynamic.next().map_or(0, |&offset| u64::from(offset))
			} else {
				0
			};
			let snapshot = if matches!(bound, Bound::Stream { .. }) {
				slabs.as_mut().map(|slabs| *slabs.next().unwrap())
			} else {
				None
			};
			match (table, bound) {
				(Table::Buffer, Bound::Buffer { buffer, offset, .. }) => {
					for (stage, slot) in at.iter().enumerate() {
						if let Some(slot) = slot {
							let offset = (offset + extra) as usize;
							state.buffer(render, stage, usize::from(*slot), buffer.raw(), offset);
						}
					}
				},
				(Table::Buffer, Bound::Stream { stream, offset, .. }) => {
					let index = snapshot.unwrap_or_else(|| done.hold(stream.get()));
					let slab = &done.held[index];
					for (stage, slot) in at.iter().enumerate() {
						if let Some(slot) = slot {
							let offset = (offset + extra) as usize;
							state.buffer(render, stage, usize::from(*slot), slab, offset);
						}
					}
				},
				(Table::Texture, Bound::Texture(texture)) => {
					for (stage, slot) in at.iter().enumerate() {
						if let Some(slot) = slot {
							state.texture(render, stage, usize::from(*slot), texture);
						}
					}
				},
				(Table::Sampler, Bound::Sampler(sampler)) => {
					for (stage, slot) in at.iter().enumerate() {
						if let Some(slot) = slot {
							state.sampler(render, stage, usize::from(*slot), sampler.raw());
						}
					}
				},
				_ => {},
			}
		}
		state.sizes.bind(group, bindings, piped.sized_groups);
	}

	/// Encodes a validated texture copy.
	fn copy_now(&mut self, copy: &TextureCopy<'_, Metal>) {
		if self.blit.is_none() {
			let Some(buffer) = self.buffer() else {
				return;
			};
			let Some(blit) = buffer.blitCommandEncoder() else {
				self
					.shared
					.faults
					.raise(crate::gpu::types::Error::Gpu("Metal made no blit encoder".to_owned()));
				return;
			};
			self.blit = Some(Obj(blit));
		}
		let Some(blit) = &self.blit else {
			return;
		};
		let [width, height] = copy.size;
		let size = MTLSize { width: width as usize, height: height as usize, depth: 1 };
		let origin = |[x, y]: [u32; 2]| MTLOrigin { x: x as usize, y: y as usize, z: 0 };
		for layer in 0..copy.layers as usize {
			// SAFETY: both regions and the layers lie inside their textures, of
			// one format (checked above).
			unsafe {
				blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
					copy.src.raw(),
					layer,
					0,
					origin(copy.src_at),
					size,
					copy.dst.raw(),
					layer,
					0,
					origin(copy.dst_at),
				);
			}
		}
	}
}

#[cfg(test)]
mod tests {
	use objc2_metal::MTLStoreAction;
	use smallvec::smallvec;

	use super::{Bindings, FRAGMENT, SizedArrays, Sizes, VERTEX, store_action};
	use crate::gpu::types::Store;

	fn sized(slot: u8, entries: &[(u8, u8)]) -> [Option<SizedArrays>; 2] {
		[Some(SizedArrays { slot, entries: entries.into() }), None]
	}

	#[test]
	fn a_buffer_invalidates_sizes_only_in_its_stage_and_slot() {
		let mut sizes = Sizes::EMPTY;
		assert!(sizes.upload(VERTEX, 3, smallvec![64]).is_some());
		assert!(sizes.upload(FRAGMENT, 3, smallvec![64]).is_some());

		sizes.overwrite(VERTEX, 4);
		assert!(!sizes.dirty);
		assert!(sizes.upload(VERTEX, 3, smallvec![64]).is_none());

		sizes.overwrite(VERTEX, 3);
		assert!(sizes.dirty);
		assert!(sizes.upload(FRAGMENT, 3, smallvec![64]).is_none());
		assert!(sizes.upload(VERTEX, 3, smallvec![64]).is_some());
	}

	#[test]
	fn a_pipeline_switch_rechecks_a_different_array_list_or_slot() {
		let mut sizes = Sizes::EMPTY;
		let first = sized(3, &[(0, 0)]);
		let expanded = sized(3, &[(0, 0), (0, 1)]);
		let moved = sized(4, &[(0, 0), (0, 1)]);

		assert!(sizes.upload(VERTEX, 3, smallvec![64]).is_some());
		sizes.pipeline(Some(&first), &expanded);
		assert!(std::mem::take(&mut sizes.dirty));
		assert!(sizes.upload(VERTEX, 3, smallvec![64, 128]).is_some());

		sizes.pipeline(Some(&expanded), &moved);
		assert!(std::mem::take(&mut sizes.dirty));
		assert!(sizes.upload(VERTEX, 4, smallvec![64, 128]).is_some());
	}

	#[test]
	fn a_pipeline_switch_reuses_identical_slot_and_bytes() {
		let mut sizes = Sizes::EMPTY;
		let first = sized(3, &[(0, 0)]);
		let same = sized(3, &[(0, 0)]);
		let another_array = sized(3, &[(0, 1)]);

		assert!(sizes.upload(VERTEX, 3, smallvec![64]).is_some());
		sizes.pipeline(Some(&first), &same);
		assert!(!sizes.dirty);
		sizes.pipeline(Some(&same), &another_array);
		assert!(sizes.dirty);
		assert!(sizes.upload(VERTEX, 3, smallvec![64]).is_none());
	}

	#[test]
	fn rebinding_the_same_group_with_a_dynamic_offset_preserves_sizes() {
		let mut sizes = Sizes::EMPTY;
		let bindings = Bindings::new(&[]);
		let same = bindings.clone();
		let used = SizedArrays::groups(&sized(3, &[(0, 1)]));

		sizes.bind(0, &bindings, used);
		assert!(std::mem::take(&mut sizes.dirty));
		sizes.bind(0, &same, used);
		assert!(!sizes.dirty);

		sizes.pipeline(None, &sized(3, &[(0, 1)]));
		sizes.bind(0, &same, used);
		assert!(sizes.dirty);
	}

	#[test]
	fn a_texture_only_group_does_not_dirty_sizes() {
		let mut sizes = Sizes::EMPTY;
		let bindings = Bindings::new(&[]);
		let pipeline = sized(3, &[(0, 0)]);
		let used = SizedArrays::groups(&pipeline);

		sizes.bind(1, &bindings, used);
		assert!(!sizes.dirty);
		sizes.pipeline(None, &pipeline);
		sizes.bind(1, &Bindings::new(&[]), used);
		assert!(sizes.dirty);
	}

	#[test]
	fn a_resolve_stores_what_the_pass_keeps() {
		assert_eq!(store_action(Store::Store, false), MTLStoreAction::Store);
		assert_eq!(store_action(Store::Discard, false), MTLStoreAction::DontCare);
		assert_eq!(store_action(Store::Store, true), MTLStoreAction::StoreAndMultisampleResolve);
		assert_eq!(store_action(Store::Discard, true), MTLStoreAction::MultisampleResolve);
	}
}
