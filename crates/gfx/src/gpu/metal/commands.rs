//! A recorder ([`Commands`]): one Metal command buffer, encoded into as the
//! front records.

use std::{fmt, ops::Range, ptr::NonNull, sync::Arc};

use objc2::runtime::ProtocolObject;
use objc2_metal::{
	MTLBlitCommandEncoder, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandEncoder,
	MTLCounterDontSample, MTLIndexType, MTLLoadAction, MTLOrigin, MTLRenderCommandEncoder,
	MTLRenderPassDescriptor, MTLSamplerState, MTLScissorRect, MTLSize, MTLStoreAction, MTLViewport,
	MTLWinding,
};
use smallvec::SmallVec;

use super::{
	Metal, Obj,
	device::Shared,
	done::Done,
	pipeline::{FRAGMENT, MAX_BUFFERS, Pipeline, Placed, Table, VERTEX, vertex_slot},
	resources::{Bindings, Bound, Buffer, Texture},
	stopwatch::Stamped,
};
use crate::gpu::{
	backend,
	types::{Load, MAX_GROUPS, PassDesc, Store, TextureCopy},
};

/// Textures of a stage's argument table the encoder state tracks.
const TEXTURES: usize = 31;
/// Samplers of a stage's argument table.
const SAMPLERS: usize = 16;

/// A recorder: one command buffer, made when first needed, which
/// consecutive passes and copies share.
pub struct Commands {
	shared: Arc<Shared>,
	buffer: Option<Obj<ProtocolObject<dyn MTLCommandBuffer>>>,
	render: Option<Obj<ProtocolObject<dyn MTLRenderCommandEncoder>>>,
	blit:   Option<Obj<ProtocolObject<dyn MTLBlitCommandEncoder>>>,
	/// The descriptor every pass begins from, emptied of its resources
	/// once its encoder copied it.
	pass:   Option<Obj<MTLRenderPassDescriptor>>,
	/// What the buffer's completion settles.
	done:   Done,
	/// The draw state of the pass being encoded.
	state:  Box<State>,
}

impl fmt::Debug for Commands {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Commands")
			.field("buffer", &self.buffer)
			.field("in_pass", &self.render.is_some())
			.finish_non_exhaustive()
	}
}

/// What a pass has set, so a bind sets only what changed.
struct State {
	pipeline: Option<Pipeline>,
	/// What is bound at each group, for the sizes of its storage arrays.
	groups:   [Option<Bindings>; MAX_GROUPS],
	/// The sizes buffers are to be set again before the next draw.
	sizes:    bool,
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
		groups:   [const { None }; MAX_GROUPS],
		sizes:    false,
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
		if !std::mem::take(&mut self.sizes) {
			return;
		}
		let Some(pipeline) = &self.pipeline else {
			return;
		};
		let piped = pipeline.piped();
		for stage in [VERTEX, FRAGMENT] {
			let (sized, Some(slot)) = (&piped.sized[stage], piped.slots.sizes[stage]) else {
				continue;
			};
			if sized.is_empty() {
				continue;
			}
			let sizes: SmallVec<[u32; 8]> = sized
				.iter()
				.map(|&(group, entry)| {
					self.groups[usize::from(group)]
						.as_ref()
						.and_then(|bindings| bindings.entries().get(usize::from(entry)))
						.map_or(0, |bound| bound.size().min(u64::from(u32::MAX)) as u32)
				})
				.collect();
			let bytes = NonNull::from(&sizes[..]).cast();
			let len = size_of_val(&sizes[..]);
			// SAFETY: `len` bytes at `bytes`, which Metal copies, into a slot
			// inside the table (well under the 4 KiB `setBytes` takes).
			unsafe {
				if stage == VERTEX {
					render.setVertexBytes_length_atIndex(bytes, len, usize::from(slot));
				} else {
					render.setFragmentBytes_length_atIndex(bytes, len, usize::from(slot));
				}
			}
		}
		// The table now holds bytes, not a buffer, at the sizes slots.
		for stage in [VERTEX, FRAGMENT] {
			if let Some(slot) = piped.slots.sizes[stage] {
				self.buffers[stage][usize::from(slot)] = (0, 0);
			}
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
			state: Box::new(State::EMPTY),
		}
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

	/// Its command buffer, every encoder ended, and what the buffer's
	/// completion settles; `None` when it recorded nothing.
	pub(super) fn finish(mut self) -> Option<(Obj<ProtocolObject<dyn MTLCommandBuffer>>, Done)> {
		self.end_pass_encoder();
		self.end_blit();
		let buffer = self.buffer.take()?;
		Some((buffer, std::mem::take(&mut self.done)))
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

/// Empties `desc` of what a pass set and the next might not, once its
/// encoder copied it: it must not keep a pass's textures (a drawable's
/// among them) or stopwatch alive. Every pass sets the rest itself.
fn clear(desc: &MTLRenderPassDescriptor) {
	// SAFETY: attachment 0 exists on every device, and sample buffer
	// attachment 0 wherever a pass could set it.
	unsafe {
		let color = desc.colorAttachments().objectAtIndexedSubscript(0);
		color.setTexture(None);
		color.setResolveTexture(None);
		desc.depthAttachment().setTexture(None);
		let samples = desc.sampleBufferAttachments().objectAtIndexedSubscript(0);
		samples.setSampleBuffer(None);
		samples.setStartOfVertexSampleIndex(MTLCounterDontSample);
		samples.setEndOfFragmentSampleIndex(MTLCounterDontSample);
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
		if let Some(depth) = desc.depth {
			let attachment = raw.depthAttachment();
			attachment.setTexture(Some(depth.raw()));
			attachment.setLoadAction(MTLLoadAction::Clear);
			attachment.setClearDepth(1.0);
			attachment.setStoreAction(MTLStoreAction::DontCare);
		}
		if let Some(stamp) = desc.stamp {
			// SAFETY: attachment 0 exists wherever counters are sampled; the
			// sample indices are inside the stopwatch's buffer (two per lap).
			unsafe {
				let samples = raw.sampleBufferAttachments().objectAtIndexedSubscript(0);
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
		}
		let render = self
			.buffer()
			.and_then(|buffer| buffer.renderCommandEncoderWithDescriptor(&raw));
		clear(&raw);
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
		self.end_pass_encoder();
	}

	fn viewport(&mut self, [x, y, width, height]: [f32; 4]) {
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

	fn scissor(&mut self, [x, y, width, height]: [u32; 4]) {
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
		render.setRenderPipelineState(&piped.state);
		render.setCullMode(piped.cull);
		if let Some(depth) = &piped.depth {
			render.setDepthStencilState(Some(depth));
		}
		self.state.pipeline = Some(pipeline.clone());
		self.state.sizes = true;
	}

	fn bind(&mut self, group: u32, bindings: &Bindings, offsets: &[u32]) {
		let Self { render, state, done, .. } = self;
		let Some(render) = render.as_deref() else {
			return;
		};
		let Some(pipeline) = state.pipeline.clone() else {
			return;
		};
		let Some(entries) = pipeline.piped().slots.groups.get(group as usize) else {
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
					let slab = stream.get();
					for (stage, slot) in at.iter().enumerate() {
						if let Some(slot) = slot {
							let offset = (offset + extra) as usize;
							state.buffer(render, stage, usize::from(*slot), &slab, offset);
						}
					}
					// Out of the stream's ring until the command buffer completed.
					if !done.held.iter().any(|held| Arc::ptr_eq(held, &slab)) {
						done.held.push(slab);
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
		if let Some(slot) = state.groups.get_mut(group as usize) {
			*slot = Some(bindings.clone());
		}
		state.sizes = true;
	}

	fn vertices(&mut self, slot: u32, buffer: &Buffer, offset: u64) {
		if let Some(render) = self.render.as_deref() {
			self
				.state
				.buffer(render, VERTEX, vertex_slot(slot), buffer.raw(), offset as usize);
		}
	}

	fn indices(&mut self, buffer: &Buffer, offset: u64) {
		self.state.index = Some((buffer.clone(), offset));
	}

	fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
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

	use super::store_action;
	use crate::gpu::types::Store;

	#[test]
	fn a_resolve_stores_what_the_pass_keeps() {
		assert_eq!(store_action(Store::Store, false), MTLStoreAction::Store);
		assert_eq!(store_action(Store::Discard, false), MTLStoreAction::DontCare);
		assert_eq!(store_action(Store::Store, true), MTLStoreAction::StoreAndMultisampleResolve);
		assert_eq!(store_action(Store::Discard, true), MTLStoreAction::MultisampleResolve);
	}
}
