//! Replaying a recorder on the device's thread: passes onto cached
//! framebuffers, groups onto GL's binding points, draws with the first
//! instance and base vertex GL takes or the shader's uniform and buffer
//! offsets where it takes none.

use std::{num::NonZeroU32, sync::Arc};

use glow::HasContext;

use super::{
	commands::{Begin, Op, Texels},
	conv::{self, Kind},
	resources::{Bound, BufferInner, GlBindings, PipelineInner, TextureInner},
	worker::Worker,
};
use crate::gpu::types::{Blend, DepthState, Load, MAX_DYNAMIC, MAX_VERTEX_BUFFERS, Step, Store};

/// Sampler binding points a program can pair with texture units.
const SAMPLERS: usize = 16;

/// One attachment of a framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Attachment {
	/// A 2D texture's mip 0.
	Plain(NonZeroU32),
	/// An array texture's mip 0, layer 0.
	Array(NonZeroU32),
	/// A renderbuffer.
	Renderbuffer(NonZeroU32),
}

impl Attachment {
	/// `texture`'s; `None` when it has no storage.
	pub fn of(texture: &TextureInner) -> Option<Self> {
		let name = texture.name.get()?;
		Some(match texture.kind {
			Kind::Plain => Self::Plain(name),
			Kind::Array => Self::Array(name),
			Kind::Renderbuffer => Self::Renderbuffer(name),
		})
	}

	/// Attaches it (layer `layer` of an array) at `attachment` of the
	/// framebuffer bound to `target`.
	///
	/// # Safety
	/// The context is current on this thread.
	pub unsafe fn attach(self, gl: &glow::Context, target: u32, attachment: u32, layer: u32) {
		// SAFETY: the caller's contract.
		unsafe {
			match self {
				Self::Plain(name) => gl.framebuffer_texture_2d(
					target,
					attachment,
					glow::TEXTURE_2D,
					Some(glow::NativeTexture(name)),
					0,
				),
				Self::Array(name) => gl.framebuffer_texture_layer(
					target,
					attachment,
					Some(glow::NativeTexture(name)),
					0,
					layer as i32,
				),
				Self::Renderbuffer(name) => gl.framebuffer_renderbuffer(
					target,
					attachment,
					glow::RENDERBUFFER,
					Some(glow::NativeRenderbuffer(name)),
				),
			}
		}
	}

	/// Whether it is object `name` (a renderbuffer's or a texture's).
	fn is(self, name: NonZeroU32, renderbuffer: bool) -> bool {
		match self {
			Self::Plain(own) | Self::Array(own) => !renderbuffer && own == name,
			Self::Renderbuffer(own) => renderbuffer && own == name,
		}
	}
}

/// What a cached framebuffer has attached.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Attachments {
	/// The color.
	pub color: Attachment,
	/// The depth.
	pub depth: Option<Attachment>,
}

impl Attachments {
	/// Whether object `name` is attached.
	pub fn names(&self, name: NonZeroU32, renderbuffer: bool) -> bool {
		self.color.is(name, renderbuffer) || self.depth.is_some_and(|d| d.is(name, renderbuffer))
	}
}

/// The fixed-function state of a pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fixed {
	blend:    Option<Blend>,
	depth:    Option<DepthState>,
	cull:     Option<u32>,
	coverage: bool,
}

impl Fixed {
	/// `pipeline`'s.
	const fn of(pipeline: &PipelineInner) -> Self {
		Self {
			blend:    pipeline.blend,
			depth:    pipeline.depth,
			cull:     pipeline.cull,
			coverage: pipeline.coverage,
		}
	}
}

/// GL state set by the last pipeline, to skip setting it again.
#[derive(Debug, Default)]
pub struct Shadow {
	program:     Option<glow::NativeProgram>,
	/// The vertex array bound.
	pub vao:     Option<glow::NativeVertexArray>,
	/// The fixed-function state set (`None`: unknown).
	fixed:       Option<Fixed>,
	/// The depth state was changed since (a pass's depth clear).
	depth_dirty: bool,
}

impl Shadow {
	/// Forgets the program and vertex array: their names may be reused.
	pub const fn forget_program(&mut self) {
		self.program = None;
		self.vao = None;
	}
}

/// The pass being replayed.
#[derive(Debug)]
struct Pass {
	/// Nothing of it runs: its framebuffer could not be made.
	skip:  bool,
	fbo:   Option<glow::NativeFramebuffer>,
	begin: Box<Begin>,
	/// The texels it touches.
	area:  [u32; 4],
}

/// Draw state of the recorder being replayed.
#[derive(Debug)]
pub struct Replay {
	pass:           Option<Pass>,
	pipeline:       Option<Arc<PipelineInner>>,
	/// The samplers bound at each sampler point.
	samplers:       [Option<glow::NativeSampler>; SAMPLERS],
	samplers_dirty: bool,
	vertices:       [Option<(Arc<BufferInner>, u64)>; MAX_VERTEX_BUFFERS],
	vertices_dirty: bool,
	index:          Option<(glow::NativeBuffer, u64)>,
	index_dirty:    bool,
	/// The first instance and base vertex the vertex buffers were bound
	/// for, where GL does not take them.
	shift:          (u32, i32),
}

impl Default for Replay {
	fn default() -> Self {
		Self {
			pass:           None,
			pipeline:       None,
			samplers:       [None; SAMPLERS],
			samplers_dirty: false,
			vertices:       [const { None }; MAX_VERTEX_BUFFERS],
			vertices_dirty: false,
			index:          None,
			index_dirty:    false,
			shift:          (0, 0),
		}
	}
}

impl Replay {
	/// Whether a pass was begun and not ended.
	pub const fn in_pass(&self) -> bool {
		self.pass.is_some()
	}

	/// Whether the ops of the current pass are skipped.
	fn skipping(&self) -> bool {
		self.pass.as_ref().is_some_and(|pass| pass.skip)
	}
}

/// The GL name of `buffer`.
fn buffer_name(buffer: &BufferInner) -> Option<glow::NativeBuffer> {
	buffer.name.get().map(glow::NativeBuffer)
}

impl Worker {
	/// Runs one recorded op.
	pub(super) fn op(&mut self, replay: &mut Replay, op: Op) {
		if replay.skipping() && !matches!(op, Op::End) {
			return;
		}
		// SAFETY: the context is current on this thread (every GL call of
		// the replay), and the front hands only live resources, complete
		// draw state and rectangles inside their targets.
		unsafe {
			match op {
				Op::Begin(begin) => self.begin_pass(replay, begin),
				Op::End => self.end_pass(replay),
				Op::Viewport([x, y, width, height]) => self.gl.viewport(
					x.round() as i32,
					y.round() as i32,
					width.round() as i32,
					height.round() as i32,
				),
				Op::Scissor([x, y, width, height]) => {
					self
						.gl
						.scissor(x as i32, y as i32, width as i32, height as i32);
				},
				Op::Pipeline(pipeline) => self.set_pipeline(replay, &pipeline.0),
				Op::Bind { group, bindings, offsets } => self.bind(replay, group, &bindings, offsets),
				Op::Vertices { slot, buffer, offset } => {
					if let Some(at) = replay.vertices.get_mut(slot as usize) {
						*at = Some((buffer, offset));
						replay.vertices_dirty = true;
					}
				},
				Op::Indices { buffer, offset } => {
					replay.index = buffer_name(&buffer).map(|name| (name, offset));
					replay.index_dirty = true;
				},
				Op::Draw { vertices, instances } => {
					if !self.prepare(replay, instances.start, 0) {
						return;
					}
					let Some(pipeline) = &replay.pipeline else {
						return;
					};
					let count = vertices.len() as i32;
					let instance_count = instances.len() as i32;
					if self.features.dialect.draw_parameters {
						self.gl.draw_arrays_instanced_base_instance(
							pipeline.topology,
							vertices.start as i32,
							count,
							instance_count,
							instances.start,
						);
					} else {
						self.gl.draw_arrays_instanced(
							pipeline.topology,
							vertices.start as i32,
							count,
							instance_count,
						);
					}
				},
				Op::DrawIndexed { indices, base_vertex, instances } => {
					self.draw_indexed(replay, indices, base_vertex, instances);
				},
				Op::Copy(copy) => self.copy(&copy),
			}
		}
	}

	/// Begins a pass: binds its framebuffer, sets the viewport and scissor
	/// over it and clears what it clears.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn begin_pass(&mut self, replay: &mut Replay, begin: Box<Begin>) {
		if replay.pass.is_some() {
			self.end_pass(replay);
		}
		let whole = [0, 0, begin.color.size[0], begin.color.size[1]];
		let area = begin.area.unwrap_or(whole);
		*replay = Replay::default();
		let fbo = self.framebuffer(&begin.color, begin.depth.as_deref());
		let Some(fbo) = fbo else {
			// Its stamps were counted as submitted: they answer, lost.
			if let Some((watch, lap)) = &begin.opening {
				watch.record(*lap, true, None);
			}
			replay.pass = Some(Pass { skip: true, fbo: None, begin, area });
			return;
		};
		// The lap starts with the pass's clears.
		if let Some((watch, lap)) = &begin.opening {
			self.stamp(watch, *lap, true);
		}
		let gl = &self.gl;
		// SAFETY: the caller's contract.
		unsafe {
			gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fbo));
			gl.viewport(0, 0, whole[2] as i32, whole[3] as i32);
			gl.enable(glow::SCISSOR_TEST);
			gl.scissor(area[0] as i32, area[1] as i32, area[2] as i32, area[3] as i32);
			if let Load::Clear(color) = begin.load {
				gl.clear_buffer_f32_slice(glow::COLOR, 0, &color);
			}
			if begin.depth.is_some() {
				gl.depth_mask(true);
				gl.clear_depth_f32(1.0);
				gl.clear(glow::DEPTH_BUFFER_BIT);
				self.shadow.depth_dirty = true;
			}
		}
		replay.pass = Some(Pass { skip: false, fbo: Some(fbo), begin, area });
	}

	/// Ends the pass: resolves its area, then lets go of what it does not
	/// keep (tile-based GPUs then store nothing of it).
	pub(super) fn end_pass(&mut self, replay: &mut Replay) {
		let Some(pass) = replay.pass.take() else {
			return;
		};
		let (Some(fbo), false) = (pass.fbo, pass.skip) else {
			if let Some((watch, lap)) = &pass.begin.closing {
				watch.record(*lap, false, None);
			}
			return;
		};
		let [x, y, width, height] = pass.area.map(|n| n as i32);
		let resolve = pass
			.begin
			.resolve
			.as_ref()
			.and_then(|resolve| self.framebuffer(resolve, None));
		let gl = &self.gl;
		// SAFETY: the context is current on this thread.
		unsafe {
			if let Some(resolved) = resolve {
				gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
				gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(resolved));
				gl.disable(glow::SCISSOR_TEST);
				gl.blit_framebuffer(
					x,
					y,
					x + width,
					y + height,
					x,
					y,
					x + width,
					y + height,
					glow::COLOR_BUFFER_BIT,
					glow::NEAREST,
				);
				gl.enable(glow::SCISSOR_TEST);
				gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
				gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(fbo));
			}
			let mut gone = Vec::with_capacity(2);
			if pass.begin.store == Store::Discard {
				gone.push(glow::COLOR_ATTACHMENT0);
			}
			if pass.begin.depth.is_some() {
				gone.push(glow::DEPTH_ATTACHMENT);
			}
			if !gone.is_empty() {
				gl.invalidate_framebuffer(glow::DRAW_FRAMEBUFFER, &gone);
			}
		}
		if let Some((watch, lap)) = &pass.begin.closing {
			self.stamp(watch, *lap, false);
		}
	}

	/// Draws with `pipeline` from here on.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn set_pipeline(&mut self, replay: &mut Replay, pipeline: &Arc<PipelineInner>) {
		if replay
			.pipeline
			.as_ref()
			.is_some_and(|current| Arc::ptr_eq(current, pipeline))
		{
			return;
		}
		replay.pipeline = Some(Arc::clone(pipeline));
		replay.samplers_dirty = true;
		replay.vertices_dirty = true;
		replay.index_dirty = true;
		let gl = &self.gl;
		let shadow = &mut self.shadow;
		// SAFETY: the caller's contract.
		unsafe {
			if shadow.program != Some(pipeline.program) {
				gl.use_program(Some(pipeline.program));
				shadow.program = Some(pipeline.program);
			}
			let vao = pipeline.vao.unwrap_or(self.empty);
			if shadow.vao != Some(vao) {
				gl.bind_vertex_array(Some(vao));
				shadow.vao = Some(vao);
			}
			let fixed = Fixed::of(pipeline);
			let old = shadow.fixed.filter(|_| !shadow.depth_dirty);
			let old_depth = old.map(|old| old.depth);
			let old = shadow.fixed;
			if old.is_none_or(|old| old.blend != fixed.blend) {
				match pipeline.blend {
					Some(blend) => {
						gl.enable(glow::BLEND);
						gl.blend_func_separate(
							conv::factor(blend.color[0]),
							conv::factor(blend.color[1]),
							conv::factor(blend.alpha[0]),
							conv::factor(blend.alpha[1]),
						);
					},
					None => gl.disable(glow::BLEND),
				}
			}
			if old_depth != Some(fixed.depth) {
				match pipeline.depth {
					Some(depth) => {
						gl.enable(glow::DEPTH_TEST);
						gl.depth_func(conv::compare(depth.compare));
						gl.depth_mask(depth.write);
					},
					None => gl.disable(glow::DEPTH_TEST),
				}
			}
			if old.is_none_or(|old| old.cull != fixed.cull) {
				match pipeline.cull {
					Some(face) => {
						gl.enable(glow::CULL_FACE);
						gl.cull_face(face);
					},
					None => gl.disable(glow::CULL_FACE),
				}
			}
			if old.is_none_or(|old| old.coverage != fixed.coverage) {
				if pipeline.coverage {
					gl.enable(glow::SAMPLE_ALPHA_TO_COVERAGE);
				} else {
					gl.disable(glow::SAMPLE_ALPHA_TO_COVERAGE);
				}
			}
			shadow.fixed = Some(fixed);
			shadow.depth_dirty = false;
		}
	}

	/// Binds group `group` at the binding points the current pipeline's
	/// layout gives it.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn bind(
		&self,
		replay: &mut Replay,
		group: u8,
		bindings: &GlBindings,
		offsets: [u32; MAX_DYNAMIC],
	) {
		let Some(pipeline) = &replay.pipeline else {
			return;
		};
		let Some(base) = pipeline.bases.get(group as usize) else {
			return;
		};
		let gl = &self.gl;
		let mut dynamic = offsets.into_iter();
		for (class, index, bound) in &bindings.0.entries {
			let slot = base[class.index()].saturating_add(*index);
			// SAFETY: the caller's contract.
			unsafe {
				match bound {
					Bound::Uniform { buffer, offset, size, dynamic: moves } => {
						let extra = if *moves {
							dynamic.next().unwrap_or(0)
						} else {
							0
						};
						if let Some(name) = buffer_name(buffer) {
							gl.bind_buffer_range(
								glow::UNIFORM_BUFFER,
								u32::from(slot),
								Some(name),
								(offset + u64::from(extra)) as i32,
								*size as i32,
							);
						}
					},
					Bound::Storage { buffer, offset, size } => {
						if let Some(name) = buffer_name(buffer) {
							gl.bind_buffer_range(
								glow::SHADER_STORAGE_BUFFER,
								u32::from(slot),
								Some(name),
								*offset as i32,
								*size as i32,
							);
						}
					},
					Bound::Texture(texture) => {
						if let Some(name) = texture.name.get() {
							gl.active_texture(glow::TEXTURE0 + u32::from(slot));
							gl.bind_texture(texture.kind.target(), Some(glow::NativeTexture(name)));
						}
					},
					Bound::Sampler(sampler) => {
						if let Some(at) = replay.samplers.get_mut(slot as usize) {
							*at = sampler.name.get().map(glow::NativeSampler);
							replay.samplers_dirty = true;
						}
					},
				}
			}
		}
	}

	/// Readies a draw of instances from `first_instance` with vertices
	/// from `base_vertex`: samplers on the texture units they sample,
	/// vertex buffers (moved by what GL does not add itself), the index
	/// buffer and the first-instance uniform. False when the draw cannot
	/// run.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn prepare(&self, replay: &mut Replay, first_instance: u32, base_vertex: i32) -> bool {
		let Some(pipeline) = replay.pipeline.clone() else {
			return false;
		};
		let gl = &self.gl;
		let features = self.features;
		// SAFETY: the caller's contract.
		unsafe {
			if replay.samplers_dirty {
				replay.samplers_dirty = false;
				for &(unit, sampler) in &pipeline.pairs {
					let raw = sampler.and_then(|s| replay.samplers.get(s as usize).copied().flatten());
					gl.bind_sampler(u32::from(unit), raw);
				}
			}
			let shift = (
				if features.dialect.draw_parameters {
					0
				} else {
					first_instance
				},
				if features.base_vertex { 0 } else { base_vertex },
			);
			if shift != replay.shift {
				replay.shift = shift;
				replay.vertices_dirty = true;
			}
			if replay.vertices_dirty {
				replay.vertices_dirty = false;
				for (slot, layout) in pipeline.slots.iter().enumerate() {
					let Some((buffer, offset)) = &replay.vertices[slot] else {
						continue;
					};
					let moved = match layout.step {
						Step::Instance => i64::from(shift.0) * i64::from(layout.stride),
						Step::Vertex => i64::from(shift.1) * i64::from(layout.stride),
					};
					let Ok(offset) = i32::try_from(*offset as i64 + moved) else {
						return false;
					};
					if offset < 0 {
						return false;
					}
					gl.bind_vertex_buffer(
						slot as u32,
						buffer_name(buffer),
						offset,
						layout.stride as i32,
					);
				}
			}
			if replay.index_dirty {
				replay.index_dirty = false;
				gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, replay.index.map(|(name, _)| name));
			}
			if let Some(location) = &pipeline.first_instance
				&& pipeline
					.first_value
					.swap(first_instance, std::sync::atomic::Ordering::Relaxed)
					!= first_instance
			{
				gl.uniform_1_u32(Some(location), first_instance);
			}
		}
		true
	}

	/// Draws indices.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn draw_indexed(
		&self,
		replay: &mut Replay,
		indices: std::ops::Range<u32>,
		base_vertex: i32,
		instances: std::ops::Range<u32>,
	) {
		// SAFETY: the caller's contract.
		unsafe {
			if !self.prepare(replay, instances.start, base_vertex) {
				return;
			}
			let (Some(pipeline), Some((_, index_offset))) = (&replay.pipeline, replay.index) else {
				return;
			};
			let gl = &self.gl;
			let mode = pipeline.topology;
			let count = indices.len() as i32;
			let offset = (index_offset + u64::from(indices.start) * 4) as i32;
			let instance_count = instances.len() as i32;
			if self.features.dialect.draw_parameters {
				gl.draw_elements_instanced_base_vertex_base_instance(
					mode,
					count,
					glow::UNSIGNED_INT,
					offset,
					instance_count,
					base_vertex,
					instances.start,
				);
			} else if base_vertex != 0 && self.features.base_vertex {
				gl.draw_elements_instanced_base_vertex(
					mode,
					count,
					glow::UNSIGNED_INT,
					offset,
					instance_count,
					base_vertex,
				);
			} else {
				gl.draw_elements_instanced(mode, count, glow::UNSIGNED_INT, offset, instance_count);
			}
		}
	}

	/// Copies texels between textures: in one call where the GL copies
	/// images, else blitting layer by layer.
	///
	/// # Safety
	/// The context is current on this thread.
	unsafe fn copy(&self, copy: &Texels) {
		let (Some(src), Some(dst)) = (Attachment::of(&copy.src), Attachment::of(&copy.dst)) else {
			return;
		};
		let [sx, sy] = copy.src_at.map(|n| n as i32);
		let [dx, dy] = copy.dst_at.map(|n| n as i32);
		let [width, height] = copy.size.map(|n| n as i32);
		let gl = &self.gl;
		// SAFETY: the caller's contract.
		unsafe {
			if self.features.copy_image {
				let name = |at: Attachment| match at {
					Attachment::Plain(n) | Attachment::Array(n) | Attachment::Renderbuffer(n) => {
						glow::NativeTexture(n)
					},
				};
				gl.copy_image_sub_data(
					name(src),
					copy.src.kind.target(),
					0,
					sx,
					sy,
					0,
					name(dst),
					copy.dst.kind.target(),
					0,
					dx,
					dy,
					0,
					width,
					height,
					copy.layers as i32,
				);
				return;
			}
			let [read, draw] = self.scratch;
			gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(read));
			gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(draw));
			gl.disable(glow::SCISSOR_TEST);
			for layer in 0..copy.layers {
				src.attach(gl, glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, layer);
				dst.attach(gl, glow::DRAW_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, layer);
				gl.blit_framebuffer(
					sx,
					sy,
					sx + width,
					sy + height,
					dx,
					dy,
					dx + width,
					dy + height,
					glow::COLOR_BUFFER_BIT,
					glow::NEAREST,
				);
			}
			gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
			gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
		}
	}
}
