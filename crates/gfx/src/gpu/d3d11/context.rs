//! The immediate context ([`Immediate`]) and the replay of recorded
//! commands on it.

use std::{
	ops::Range,
	sync::{Arc, atomic::Ordering},
	time::Duration,
};

use windows::{
	Win32::{
		Foundation::RECT,
		Graphics::{
			Direct3D11::{
				D3D11_BIND_CONSTANT_BUFFER, D3D11_BIND_VERTEX_BUFFER, D3D11_BOX, D3D11_BUFFER_DESC,
				D3D11_CLEAR_DEPTH, D3D11_CPU_ACCESS_WRITE, D3D11_MAP_WRITE_DISCARD,
				D3D11_MAPPED_SUBRESOURCE, D3D11_QUERY_EVENT, D3D11_SUBRESOURCE_DATA,
				D3D11_USAGE_DYNAMIC, D3D11_USAGE_IMMUTABLE, D3D11_VIEWPORT, ID3D11Buffer,
				ID3D11DepthStencilView, ID3D11DeviceContext1, ID3D11Multithread, ID3D11Query,
				ID3D11SamplerState, ID3D11ShaderResourceView, ID3DUserDefinedAnnotation,
			},
			Dxgi::Common::DXGI_FORMAT_R32_UINT,
		},
	},
	core::{BOOL, Interface, PCWSTR},
};

use super::{
	commands::{Begin, Command, Commands, Stamp, TexelCopy},
	device::Shared,
	hlsl::REGISTERS,
	pipeline::{IOTA_SLOT, Pipeline},
	resources::{Bindings, Bound, Buffer, Resource, Shadow, Window},
	stopwatch::{self, Stamps},
};
use crate::gpu::types::{Error, MAX_DYNAMIC, MAX_VERTEX_BUFFERS};

/// Nothing, for every resource register of a stage.
static NO_VIEWS: [Option<ID3D11ShaderResourceView>; 128] = [const { None }; 128];

/// The immediate context and what lives with it. Whatever touches the
/// context holds the device's one lock on this, without a timeout.
#[derive(Debug)]
pub(super) struct Immediate {
	pub context: ID3D11DeviceContext1,
	/// Pass labels for GPU debuggers, in debug builds.
	annotation:  Option<ID3DUserDefinedAnnotation>,
	/// The buffer of 0, 1, 2, … at both of its slots ([`IOTA_SLOT`]).
	iota:        [Option<ID3D11Buffer>; 2],
	/// Its elements.
	iota_len:    u32,
	/// Per constant buffer register, where the driver lacks constant buffer
	/// offsetting: the buffer each bind copies its window into, and its
	/// size.
	scratch:     Vec<(Option<ID3D11Buffer>, u64)>,
	pub stamps:  Stamps,
	/// Ends [`Self::wait`].
	event:       Option<ID3D11Query>,
}

/// What a replay has set for the pass being replayed.
#[derive(Default)]
struct State<'a> {
	pass:     Option<&'a Begin>,
	pipeline: Option<&'a Pipeline>,
	/// The vertex buffer and offset of each slot.
	vertex:   [Option<(&'a Buffer, u32)>; MAX_VERTEX_BUFFERS],
	/// Slots to set again before the next draw.
	dirty:    u8,
	/// The index buffer.
	index:    Option<&'a Buffer>,
	/// Per stage (vertex, fragment): one past the last resource register
	/// set in the pass.
	views:    [u32; 2],
}

impl Immediate {
	/// The state of `context`.
	pub(super) fn new(context: ID3D11DeviceContext1) -> Self {
		let annotation = if cfg!(debug_assertions) {
			context.cast().ok()
		} else {
			None
		};
		// Our lock serializes the backend's calls; the runtime's own guards
		// those that DXGI and `DirectComposition` make on the context.
		if let Ok(multithread) = context.cast::<ID3D11Multithread>() {
			// SAFETY: a plain flag of the context (`ID3D11Multithread`,
			// Windows 10 1607).
			let _ = unsafe { multithread.SetMultithreadProtected(true) };
		}
		Self {
			context,
			annotation,
			iota: [None, None],
			iota_len: 0,
			scratch: vec![(None, 0); REGISTERS[0] as usize],
			stamps: Stamps::default(),
			event: None,
		}
	}

	/// Replays `commands`.
	pub(super) fn replay(&mut self, shared: &Shared, commands: &Commands) {
		self.bind_indices();
		let mut state = State::default();
		for command in &commands.list {
			match command {
				Command::Begin(begin) => self.begin(shared, begin, &mut state),
				Command::End => self.end(shared, &mut state),
				Command::Viewport(rect) => self.viewport(*rect),
				Command::Scissor(rect) => self.scissor(*rect),
				Command::Pipeline(pipeline) => self.pipeline(pipeline, &mut state),
				Command::Bind { group, bindings, offsets } => {
					self.bind(shared, &mut state, *group, bindings, offsets);
				},
				Command::Vertices { slot, buffer, offset } => {
					if let Some(vertex) = state.vertex.get_mut(*slot as usize) {
						*vertex = Some((buffer, *offset));
						state.dirty |= 1_u8 << *slot;
					}
				},
				Command::Indices { buffer, offset } => {
					state.index = Some(buffer);
					// SAFETY: a live index buffer of 32-bit indices.
					unsafe {
						self.context.IASetIndexBuffer(
							buffer.0.raw.as_ref(),
							DXGI_FORMAT_R32_UINT,
							*offset,
						);
					}
				},
				Command::Draw { vertices, instances } => {
					if !self.ready(shared, &mut state, u64::from(vertices.end), instances.end) {
						continue;
					}
					// SAFETY: the front draws only with complete state.
					unsafe {
						self.context.DrawInstanced(
							count(vertices),
							count(instances),
							vertices.start,
							instances.start,
						);
					}
				},
				Command::DrawIndexed { indices, base, instances } => {
					let largest = state
						.index
						.and_then(|index| index.0.max_index.as_ref())
						.map_or(0, |max| max.load(Ordering::Relaxed));
					let vertices = indexed_end(largest, *base);
					if !self.ready(shared, &mut state, vertices, instances.end) {
						continue;
					}
					// SAFETY: as for `Draw`, with an index buffer set.
					unsafe {
						self.context.DrawIndexedInstanced(
							count(indices),
							count(instances),
							indices.start,
							*base,
							instances.start,
						);
					}
				},
				Command::Copy(copy) => self.copy(copy),
			}
		}
	}

	/// Readies a draw that fetches vertices below `vertices` and instances
	/// below `instances`: the buffer of 0, 1, 2, … reaches as far as its
	/// pipeline reads it, and the vertex buffers are set. False, with a
	/// fault raised, when that buffer cannot grow: the draw is skipped.
	fn ready(
		&mut self,
		shared: &Shared,
		state: &mut State<'_>,
		vertices: u64,
		instances: u32,
	) -> bool {
		let Some(pipeline) = state.pipeline else {
			return false;
		};
		let mut reach = if pipeline.0.vertex_index { vertices } else { 0 };
		if pipeline.0.instance_index {
			reach = reach.max(u64::from(instances));
		}
		if let Err(error) = self.grow_indices(shared, reach) {
			shared.faults.raise(error);
			return false;
		}
		self.vertex_buffers(state);
		true
	}

	/// Grows the buffer of 0, 1, 2, … to `len` elements at least, binding
	/// the new one at its slots: draws replayed before keep the old one.
	fn grow_indices(&mut self, shared: &Shared, len: u64) -> Result<(), Error> {
		if len <= u64::from(self.iota_len) {
			return Ok(());
		}
		let too_many = || Error::OutOfMemory(format!("{len} vertex indices"));
		let len = u32::try_from(len.next_power_of_two().max(1 << 16)).map_err(|_| too_many())?;
		let width = len.checked_mul(4).ok_or_else(too_many)?;
		let data: Vec<u32> = (0..len).collect();
		let desc = D3D11_BUFFER_DESC {
			ByteWidth:           width,
			Usage:               D3D11_USAGE_IMMUTABLE,
			BindFlags:           D3D11_BIND_VERTEX_BUFFER.0 as u32,
			CPUAccessFlags:      0,
			MiscFlags:           0,
			StructureByteStride: 0,
		};
		let init = D3D11_SUBRESOURCE_DATA {
			pSysMem:          data.as_ptr().cast(),
			SysMemPitch:      0,
			SysMemSlicePitch: 0,
		};
		let mut iota = None;
		// SAFETY: `data` holds `width` bytes, copied by the call.
		let result = unsafe {
			shared
				.device
				.CreateBuffer(&desc, Some(&init), Some(&mut iota))
		};
		let iota = shared.made("vertex index buffer", result, iota)?;
		self.iota = [Some(iota.clone()), Some(iota)];
		self.iota_len = len;
		self.bind_indices();
		Ok(())
	}

	/// Binds the buffer of 0, 1, 2, … at its slots, once it exists.
	fn bind_indices(&self) {
		if self.iota_len > 0 {
			let strides = [4_u32; 2];
			let offsets = [0_u32; 2];
			// SAFETY: two buffers, strides and offsets, as the count says.
			unsafe {
				self.context.IASetVertexBuffers(
					IOTA_SLOT,
					2,
					Some(self.iota.as_ptr()),
					Some(strides.as_ptr()),
					Some(offsets.as_ptr()),
				);
			}
		}
	}

	/// Begins `begin`'s pass: its attachments, cleared as asked, the
	/// viewport over all of them and the scissor over its area.
	fn begin<'a>(&mut self, shared: &Shared, begin: &'a Begin, state: &mut State<'a>) {
		*state = State { pass: Some(begin), ..State::default() };
		if let Some(stamp) = begin.stamp.as_ref().filter(|stamp| stamp.begin) {
			self.stamp(shared, stamp, false);
		}
		if let Some(annotation) = self.annotation.as_ref().filter(|_| !begin.label.is_empty()) {
			let label: Vec<u16> = begin.label.encode_utf16().chain([0]).collect();
			// SAFETY: a NUL-terminated label that outlives the call.
			unsafe { annotation.BeginEvent(PCWSTR(label.as_ptr())) };
		}
		let color = &begin.color.0;
		let depth = begin.depth.as_ref().and_then(|depth| depth.0.dsv.as_ref());
		// SAFETY: live views of the pass's attachments.
		unsafe {
			self
				.context
				.OMSetRenderTargets(Some(std::slice::from_ref(&color.rtv)), depth);
			if let (Some(clear), Some(rtv)) = (&begin.clear, &color.rtv) {
				self.context.ClearRenderTargetView(Some(rtv), clear);
			}
			if let Some(dsv) = depth {
				self
					.context
					.ClearDepthStencilView(Some(dsv), D3D11_CLEAR_DEPTH.0, 1.0, 0);
			}
		}
		self.viewport([0.0, 0.0, begin.size[0] as f32, begin.size[1] as f32]);
		self.scissor(begin.area);
	}

	/// Ends the pass: unbinds its attachments and the views it set, then
	/// resolves, discards and stamps as it was begun.
	fn end(&mut self, shared: &Shared, state: &mut State<'_>) {
		let Some(begin) = state.pass.take() else {
			return;
		};
		let color = &begin.color.0;
		// SAFETY: unbinding; then live textures of one size and format
		// (`resolve`), and live views (`DiscardView`).
		unsafe {
			self
				.context
				.OMSetRenderTargets(None, None::<&ID3D11DepthStencilView>);
			for (stage, &views) in state.views.iter().enumerate() {
				let none = Some(&NO_VIEWS[..views as usize]);
				match stage {
					0 if views > 0 => self.context.VSSetShaderResources(0, none),
					1 if views > 0 => self.context.PSSetShaderResources(0, none),
					_ => {},
				}
			}
			if let Some(resolve) = &begin.resolve {
				self
					.context
					.ResolveSubresource(&resolve.0.raw, 0, &color.raw, 0, color.format);
			}
			if begin.discard
				&& let Some(rtv) = &color.rtv
			{
				self.context.DiscardView(rtv);
			}
			if let Some(dsv) = begin.depth.as_ref().and_then(|depth| depth.0.dsv.as_ref()) {
				self.context.DiscardView(dsv);
			}
		}
		if let Some(stamp) = begin.stamp.as_ref().filter(|stamp| stamp.end) {
			self.stamp(shared, stamp, true);
		}
		if let Some(annotation) = self.annotation.as_ref().filter(|_| !begin.label.is_empty()) {
			// SAFETY: closes the event `begin` opened.
			unsafe { annotation.EndEvent() };
		}
		*state = State::default();
	}

	/// Writes `stamp`'s timestamp (its end when `end`).
	fn stamp(&mut self, shared: &Shared, stamp: &Stamp, end: bool) {
		let stamped = self
			.stamps
			.stamp(&shared.device, &self.context, &stamp.watch, stamp.lap, end);
		if let Err(error) = stamped {
			shared.raise("timestamp", &error);
		}
	}

	/// Maps clip space onto `rect`, depth 0 to 1.
	fn viewport(&self, rect: [f32; 4]) {
		let viewport = D3D11_VIEWPORT {
			TopLeftX: rect[0],
			TopLeftY: rect[1],
			Width:    rect[2],
			Height:   rect[3],
			MinDepth: 0.0,
			MaxDepth: 1.0,
		};
		// SAFETY: one viewport.
		unsafe { self.context.RSSetViewports(Some(&[viewport])) };
	}

	/// Limits draws to `rect`.
	fn scissor(&self, rect: [u32; 4]) {
		let rect = RECT {
			left:   rect[0] as i32,
			top:    rect[1] as i32,
			right:  (rect[0] + rect[2]) as i32,
			bottom: (rect[1] + rect[3]) as i32,
		};
		// SAFETY: one rectangle.
		unsafe { self.context.RSSetScissorRects(Some(&[rect])) };
	}

	/// Draws with `pipeline` from here on.
	fn pipeline<'a>(&self, pipeline: &'a Pipeline, state: &mut State<'a>) {
		if let Some(current) = state.pipeline {
			if Arc::ptr_eq(&current.0, &pipeline.0) {
				return;
			}
			if current.0.strides != pipeline.0.strides {
				state.dirty = u8::MAX;
			}
		} else {
			state.dirty = u8::MAX;
		}
		let inner = &pipeline.0;
		// SAFETY: live shaders and states of one pipeline.
		unsafe {
			self.context.VSSetShader(Some(&inner.vertex), None);
			self.context.PSSetShader(Some(&inner.pixel), None);
			self.context.IASetInputLayout(inner.input.as_ref());
			self.context.IASetPrimitiveTopology(inner.topology);
			self.context.RSSetState(Some(&inner.rasterizer));
			self
				.context
				.OMSetBlendState(Some(&inner.blend), None, u32::MAX);
			self.context.OMSetDepthStencilState(Some(&inner.depth), 0);
		}
		state.pipeline = Some(pipeline);
	}

	/// Sets the vertex buffers the slots changed to (or whose strides
	/// changed with the pipeline) since the last draw.
	fn vertex_buffers(&self, state: &mut State<'_>) {
		let Some(pipeline) = state.pipeline else {
			return;
		};
		let dirty = std::mem::take(&mut state.dirty);
		for (slot, vertex) in state.vertex.iter().enumerate() {
			let Some((buffer, offset)) = vertex.filter(|_| dirty & (1 << slot) != 0) else {
				continue;
			};
			let stride = pipeline.0.strides[slot];
			// SAFETY: one live buffer, stride and offset.
			unsafe {
				self.context.IASetVertexBuffers(
					slot as u32,
					1,
					Some(std::ptr::from_ref(&buffer.0.raw)),
					Some(&raw const stride),
					Some(&raw const offset),
				);
			}
		}
	}

	/// Binds group `group` at the registers the current pipeline's layout
	/// gives it.
	fn bind(
		&mut self,
		shared: &Shared,
		state: &mut State<'_>,
		group: u32,
		bindings: &Bindings,
		offsets: &[u32; MAX_DYNAMIC],
	) {
		let Some(pipeline) = state.pipeline else {
			return;
		};
		let Some(bases) = pipeline.0.layout.0.registers.bases.get(group as usize) else {
			return;
		};
		let mut dynamic = offsets.iter();
		for bound in bindings.0.iter() {
			let register = bases[bound.class as usize] + bound.local;
			match &bound.resource {
				Resource::Constant(window) => {
					let extra = if window.dynamic {
						dynamic.next().copied().unwrap_or(0)
					} else {
						0
					};
					self.constant(shared, register, bound, window, window.offset + u64::from(extra));
				},
				Resource::View(view) => {
					let views = Some(std::slice::from_ref(view));
					// SAFETY: one live view (or none) at a register below 128.
					unsafe {
						if bound.vertex {
							self.context.VSSetShaderResources(register, views);
							state.views[0] = state.views[0].max(register + 1);
						}
						if bound.fragment {
							self.context.PSSetShaderResources(register, views);
							state.views[1] = state.views[1].max(register + 1);
						}
					}
				},
				Resource::Sampler(sampler) => {
					self.sampler(register, bound, std::slice::from_ref(sampler));
				},
			}
		}
	}

	/// Binds `samplers` (one) at `register`.
	fn sampler(&self, register: u32, bound: &Bound, samplers: &[Option<ID3D11SamplerState>]) {
		let samplers = Some(samplers);
		// SAFETY: one live sampler at a register below 16.
		unsafe {
			if bound.vertex {
				self.context.VSSetSamplers(register, samplers);
			}
			if bound.fragment {
				self.context.PSSetSamplers(register, samplers);
			}
		}
	}

	/// Binds `window` of a uniform block, `offset` bytes in, at `register`.
	fn constant(
		&mut self,
		shared: &Shared,
		register: u32,
		bound: &Bound,
		window: &Window,
		offset: u64,
	) {
		if shared.offsetting {
			let first = (offset / 16) as u32;
			let count = (window.size / 16) as u32;
			let buffer = Some(std::ptr::from_ref(&window.buffer));
			// SAFETY: one buffer, first constant and count; the window lies
			// in the buffer (whole 256-byte windows, 4096 constants at most).
			unsafe {
				if bound.vertex {
					self.context.VSSetConstantBuffers1(
						register,
						1,
						buffer,
						Some(&raw const first),
						Some(&raw const count),
					);
				}
				if bound.fragment {
					self.context.PSSetConstantBuffers1(
						register,
						1,
						buffer,
						Some(&raw const first),
						Some(&raw const count),
					);
				}
			}
			return;
		}
		let Some(shadow) = &window.shadow else {
			return;
		};
		if let Err(error) = self.copy_window(shared, register, shadow, offset, window.size) {
			shared.raise("uniform binding", &error);
			return;
		}
		let buffers = Some(std::slice::from_ref(&self.scratch[register as usize].0));
		// SAFETY: one live constant buffer.
		unsafe {
			if bound.vertex {
				self.context.VSSetConstantBuffers(register, buffers);
			}
			if bound.fragment {
				self.context.PSSetConstantBuffers(register, buffers);
			}
		}
	}

	/// Copies `size` bytes of `shadow` from `offset` into the scratch
	/// constant buffer of `register`, renamed by the map: draws before keep
	/// what it held.
	fn copy_window(
		&mut self,
		shared: &Shared,
		register: u32,
		shadow: &Shadow,
		offset: u64,
		size: u64,
	) -> windows::core::Result<()> {
		let scratch = &mut self.scratch[register as usize];
		if scratch.0.is_none() || scratch.1 < size {
			let desc = D3D11_BUFFER_DESC {
				ByteWidth:           size as u32,
				Usage:               D3D11_USAGE_DYNAMIC,
				BindFlags:           D3D11_BIND_CONSTANT_BUFFER.0 as u32,
				CPUAccessFlags:      D3D11_CPU_ACCESS_WRITE.0 as u32,
				MiscFlags:           0,
				StructureByteStride: 0,
			};
			let mut buffer = None;
			// SAFETY: a complete description and a valid out slot.
			unsafe { shared.device.CreateBuffer(&desc, None, Some(&mut buffer)) }?;
			*scratch = (buffer, size);
		}
		let Some(buffer) = &scratch.0 else {
			return Ok(());
		};
		let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
		// SAFETY: a dynamic buffer mapped for writing, renamed.
		unsafe {
			self
				.context
				.Map(buffer, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))
		}?;
		let shadow = shadow.lock();
		let start = (offset as usize).min(shadow.len());
		let end = (start + size as usize).min(shadow.len());
		// SAFETY: the mapping holds at least `size` bytes, and at most that
		// many are copied.
		unsafe {
			std::ptr::copy_nonoverlapping(
				shadow[start..end].as_ptr(),
				mapped.pData.cast::<u8>(),
				end - start,
			);
			self.context.Unmap(buffer, 0);
		}
		Ok(())
	}

	/// Copies texels between textures, layer by layer.
	fn copy(&self, copy: &TexelCopy) {
		let region = D3D11_BOX {
			left:   copy.src_at[0],
			top:    copy.src_at[1],
			front:  0,
			right:  copy.src_at[0] + copy.size[0],
			bottom: copy.src_at[1] + copy.size[1],
			back:   1,
		};
		for layer in 0..copy.layers {
			// SAFETY: live textures of one format, the region inside both
			// (the front checks it).
			unsafe {
				self.context.CopySubresourceRegion(
					&copy.dst.0.raw,
					copy.dst.subresource(0, layer),
					copy.dst_at[0],
					copy.dst_at[1],
					0,
					&copy.src.0.raw,
					copy.src.subresource(0, layer),
					Some(&raw const region),
				);
			}
		}
	}

	/// Blocks until the GPU ran everything submitted, then reads every
	/// timestamp.
	pub(super) fn wait(&mut self, shared: &Shared) {
		let event = match &self.event {
			Some(event) => event.clone(),
			None => match stopwatch::query(&shared.device, D3D11_QUERY_EVENT) {
				Ok(event) => self.event.insert(event).clone(),
				Err(error) => {
					shared.raise("wait", &error);
					return;
				},
			},
		};
		// SAFETY: an event query, not in flight.
		unsafe { self.context.End(&event) };
		let mut spins = 0_u32;
		loop {
			match stopwatch::result::<BOOL>(&self.context, &event, 0) {
				Ok(Some(_)) => break,
				Ok(None) if spins < 64 => {
					spins += 1;
					std::thread::yield_now();
				},
				Ok(None) => std::thread::sleep(Duration::from_micros(250)),
				Err(error) => {
					shared.raise("wait", &error);
					break;
				},
			}
		}
		self.stamps.poll(&self.context, true);
	}
}

/// One past the largest vertex an indexed draw from `base` fetches, whose
/// index buffer holds no index above `largest`.
///
/// The largest index is the most any write put in the buffer (tracked as
/// it is written, `BufferInner::max_index`): an upper bound for any range
/// of it, so the buffer of 0, 1, 2, … covers every index a draw can read,
/// sparse high ones included, without reading the index buffer back.
fn indexed_end(largest: u32, base: i32) -> u64 {
	(i64::from(largest) + 1 + i64::from(base)).max(0) as u64
}

/// The length of `range`.
const fn count(range: &Range<u32>) -> u32 {
	range.end - range.start
}

#[cfg(test)]
mod tests {
	use super::indexed_end;

	#[test]
	fn indexed_draws_reach_past_their_largest_index_from_their_base() {
		assert_eq!(indexed_end(99, 0), 100);
		assert_eq!(indexed_end(99, 10), 110);
		// Sparse high indices count, not the index count.
		assert_eq!(indexed_end(1_000_000, 0), 1_000_001);
		// A negative base never reaches before the buffer.
		assert_eq!(indexed_end(3, -10), 0);
	}
}
