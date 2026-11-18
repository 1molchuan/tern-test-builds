//! The device as the threads that create, write and submit see it: each
//! call is a message to the device's thread, answered only where the
//! contract returns what the GL makes (pipelines, readback, waits).

use std::sync::{Arc, atomic::Ordering};

use naga::ShaderStage;
use parking_lot::Mutex;

use super::{
	Gl,
	commands::GlCommands,
	conv::{self, Kind, Texels},
	egl::{Egl, Window},
	resources::{
		BindingsInner, Bound, BufferInner, GlBindings, GlBuffer, GlLayout, GlPipeline, GlSampler,
		GlShader, GlStopwatch, GlStream, GlTexture, GroupSlots, LayoutInner, Name, PipelineInner,
		SamplerInner, Slot, TextureInner, Tx,
	},
	surface::{GlDrawable, GlSurface, SurfaceState},
	translate::{self, CLASSES, Class, Slots},
	watch::Watch,
	worker::{Fill, Job, Msg, SamplerState, Shared, Timer, VertexSlot},
};
use crate::gpu::{
	backend::Device,
	shader::Wgsl,
	types::{
		Bind, BufferDesc, BufferUses, Caps, EntryKind, Error, LayoutDesc, MAX_GROUPS, PipelineDesc,
		SamplerDesc, Source, SurfaceTarget, TextureDesc, TextureWrite,
	},
};

/// An open OpenGL device: the sender of its thread's work.
#[derive(Debug)]
pub struct GlDevice {
	pub(super) tx:     Tx,
	pub(super) shared: Arc<Shared>,
	pub(super) egl:    Arc<Egl>,
	/// The device's thread, joined as the device goes.
	pub(super) thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for GlDevice {
	fn drop(&mut self) {
		let _ = self.tx.send(Msg::Quit);
		if let Some(thread) = self.thread.take()
			&& thread.join().is_err()
		{
			tracing::error!("the OpenGL device's thread panicked");
		}
	}
}

/// Texture units a program samples, each with the sampler point it is
/// read through.
type Units = Vec<(u8, Option<u8>)>;

/// The error of a call the device's thread no longer takes.
fn gone() -> Error {
	Error::Gpu("the OpenGL device is gone".to_owned())
}

/// A debug label: only debug builds pass one on.
fn label(label: &str) -> Option<String> {
	cfg!(debug_assertions).then(|| label.to_owned())
}

/// The class of binding point an entry takes.
const fn class(kind: EntryKind) -> Class {
	match kind {
		EntryKind::Uniform { .. } => Class::Uniform,
		EntryKind::Storage => Class::Storage,
		EntryKind::Texture { .. } => Class::Texture,
		EntryKind::Sampler => Class::Sampler,
	}
}

impl GlDevice {
	/// Hands `msg` to the device's thread.
	fn send(&self, msg: Msg) -> Result<(), Error> {
		self.tx.send(msg).map_err(|_| gone())
	}

	/// Sends `msg` made with a reply sender, then waits for the reply.
	fn ask<T>(&self, msg: impl FnOnce(flume::Sender<T>) -> Msg) -> Result<T, Error> {
		let (reply, answer) = flume::bounded(1);
		self.send(msg(reply))?;
		answer.recv().map_err(|_| gone())
	}

	/// GLSL of both stages of `desc`, and the texture units the program
	/// samples with the sampler point each is read through.
	fn translate(&self, desc: &PipelineDesc<'_, Gl>) -> Result<(Job, Units), Error> {
		let layout = &desc.layout.0;
		let dialect = self.shared.features.dialect;
		let fail = |e: String| Error::Gpu(format!("pipeline {}: {e}", desc.label));
		let stage = |stage: ShaderStage, entry: &str, constants: &[(&str, f64)]| {
			let (module, info) = desc.shader.0.stage(stage, entry, constants)?;
			translate::translate(&module, &info, stage, entry, dialect, &layout.bindings).map_err(fail)
		};
		let vertex = stage(ShaderStage::Vertex, desc.vertex, &[])?;
		let fragment = stage(ShaderStage::Fragment, desc.fragment, desc.constants)?;
		let slots = desc
			.buffers
			.iter()
			.map(|buffer| VertexSlot {
				slot:       Slot { stride: buffer.stride, step: buffer.step },
				attributes: buffer.attributes.to_vec(),
			})
			.collect();
		let units = units(&layout.bindings, vertex.pairs.into_iter().chain(fragment.pairs));
		let job = Job {
			label: desc.label.to_owned(),
			first_instance: vertex.first_instance,
			vertex: vertex.source,
			fragment: fragment.source,
			slots,
		};
		Ok((job, units))
	}
}

/// Texture units a program reads and the sampler point each is sampled
/// through, from both stages' pairs of `@group @binding`s.
fn units(
	bindings: &naga::back::glsl::BindingMap,
	pairs: impl IntoIterator<Item = (naga::ResourceBinding, Option<naga::ResourceBinding>)>,
) -> Units {
	let mut units = Units::new();
	for (texture, sampler) in pairs {
		let Some(&unit) = bindings.get(&texture) else {
			continue;
		};
		let sampler = sampler.and_then(|sampler| bindings.get(&sampler).copied());
		match units.iter_mut().find(|(known, _)| *known == unit) {
			Some((_, known)) => *known = known.or(sampler),
			None => units.push((unit, sampler)),
		}
	}
	units
}

impl Device<Gl> for GlDevice {
	fn caps(&self) -> Caps {
		self.shared.caps
	}

	fn texture(&self, desc: &TextureDesc<'_>) -> Result<GlTexture, Error> {
		let inner = Arc::new(TextureInner {
			name:    Name::default(),
			kind:    Kind::of(desc),
			format:  desc.format,
			size:    desc.size,
			layers:  desc.layers.unwrap_or(1),
			mips:    desc.mips,
			samples: desc.samples,
			tx:      self.tx.clone(),
		});
		self.send(Msg::Texture(Arc::clone(&inner), label(desc.label)))?;
		Ok(GlTexture(inner))
	}

	fn sampler(&self, desc: &SamplerDesc<'_>) -> Result<GlSampler, Error> {
		let inner = Arc::new(SamplerInner { name: Name::default(), tx: self.tx.clone() });
		let state = SamplerState {
			address:    desc.address,
			filter:     desc.filter,
			mips:       desc.mips,
			anisotropy: desc.anisotropy,
		};
		self.send(Msg::Sampler(Arc::clone(&inner), state, label(desc.label)))?;
		Ok(GlSampler(inner))
	}

	fn buffer(&self, desc: &BufferDesc<'_>, contents: Option<&[u8]>) -> Result<GlBuffer, Error> {
		let inner =
			Arc::new(BufferInner { name: Name::default(), size: desc.size, tx: self.tx.clone() });
		let fill = contents.map_or(Fill::Zeros, |bytes| Fill::Bytes(bytes.to_vec()));
		self.send(Msg::Buffer(Arc::clone(&inner), fill, label(desc.label)))?;
		Ok(GlBuffer(inner))
	}

	fn stream(&self, label_: &str, size: u64, _: BufferUses) -> Result<GlStream, Error> {
		let buffer = Arc::new(BufferInner { name: Name::default(), size, tx: self.tx.clone() });
		self.send(Msg::Buffer(Arc::clone(&buffer), Fill::Stream, label(label_)))?;
		Ok(GlStream { buffer, spare: Arc::new(Mutex::new(None)) })
	}

	fn shader(&self, label: &str, wgsl: &str) -> Result<GlShader, Error> {
		Wgsl::parse(label, wgsl).map(|wgsl| GlShader(Arc::new(wgsl)))
	}

	fn layout(&self, desc: &LayoutDesc<'_>) -> Result<GlLayout, Error> {
		let mut slots = Slots::default();
		let groups = desc
			.groups
			.iter()
			.enumerate()
			.map(|(group, entries)| {
				let base = slots.base();
				for entry in *entries {
					slots.add(group as u32, entry.binding, class(entry.kind));
				}
				GroupSlots { entries: entries.to_vec(), base }
			})
			.collect();
		Ok(GlLayout(Arc::new(LayoutInner { groups, bindings: slots.into_map() })))
	}

	fn pipeline(&self, desc: &PipelineDesc<'_, Gl>) -> Result<GlPipeline, Error> {
		let layout = &desc.layout.0;
		let (job, pairs) = self.translate(desc)?;
		let linked = self.ask(|reply| Msg::Pipeline(Box::new(job), reply))??;
		let mut bases = [[0; CLASSES]; MAX_GROUPS];
		for (base, group) in bases.iter_mut().zip(&layout.groups) {
			*base = group.base;
		}
		Ok(GlPipeline(Arc::new(PipelineInner {
			program: linked.program,
			vao: linked.vao,
			first_instance: linked.first_instance,
			first_value: std::sync::atomic::AtomicU32::new(0),
			topology: conv::topology(desc.topology),
			cull: conv::cull(desc.cull),
			blend: desc.blend,
			depth: desc.depth,
			coverage: desc.alpha_to_coverage,
			bases,
			pairs,
			slots: desc
				.buffers
				.iter()
				.map(|buffer| Slot { stride: buffer.stride, step: buffer.step })
				.collect(),
			tx: self.tx.clone(),
		})))
	}

	fn bindings(
		&self,
		layout: &GlLayout,
		group: u32,
		binds: &[Bind<'_, Gl>],
	) -> Result<GlBindings, Error> {
		let group = layout
			.0
			.groups
			.get(group as usize)
			.ok_or_else(|| Error::Gpu(format!("the layout has no group {group}")))?;
		let mut counts = [0u8; CLASSES];
		let entries = group
			.entries
			.iter()
			.zip(binds)
			.map(|(entry, bind)| {
				let class = class(entry.kind);
				let index = counts[class.index()];
				counts[class.index()] += 1;
				let bound = match (entry.kind, bind) {
					(EntryKind::Uniform { dynamic, .. }, Bind::Buffer { source, offset, size }) => {
						Bound::Uniform {
							buffer: source_buffer(source),
							offset: *offset,
							size: *size,
							dynamic,
						}
					},
					(_, Bind::Buffer { source, offset, size }) => {
						Bound::Storage { buffer: source_buffer(source), offset: *offset, size: *size }
					},
					(_, Bind::Texture(texture)) => Bound::Texture(Arc::clone(&texture.0)),
					(_, Bind::Sampler(sampler)) => Bound::Sampler(Arc::clone(&sampler.0)),
				};
				(class, index, bound)
			})
			.collect();
		Ok(GlBindings(Arc::new(BindingsInner { entries })))
	}

	fn write_texture(
		&self,
		texture: &GlTexture,
		to: &TextureWrite,
		texels: &[u8],
	) -> Result<(), Error> {
		let inner = &texture.0;
		let format = Texels::of(inner.format, self.shared.features.dialect.es);
		// One copy, into tight rows the device's thread hands the GL.
		let row = to.size[0] as usize * inner.format.texel_bytes() as usize;
		let stride = to.stride as usize;
		let mut tight = Vec::with_capacity(row * to.size[1] as usize);
		for y in 0..to.size[1] as usize {
			tight.extend_from_slice(&texels[y * stride..y * stride + row]);
		}
		if format.swap {
			conv::swap_red_blue(&mut tight);
		}
		self.send(Msg::WriteTexture(Arc::clone(inner), *to, tight))
	}

	fn write_buffer(&self, buffer: &GlBuffer, offset: u64, bytes: &[u8]) -> Result<(), Error> {
		self.send(Msg::WriteBuffer(Arc::clone(&buffer.0), offset, bytes.to_vec()))
	}

	fn commands(&self) -> Result<GlCommands, Error> {
		Ok(GlCommands::default())
	}

	fn submit(
		&self,
		commands: impl IntoIterator<Item = GlCommands>,
		present: Option<GlDrawable>,
	) -> Result<(), Error> {
		let commands: Vec<GlCommands> = commands.into_iter().collect();
		for (watch, lap) in commands.iter().flat_map(|c| &c.stamps) {
			watch.submitted(*lap);
		}
		// Bounds the frames queued ahead of the display (`surface`'s
		// invariant); a failed send drops the drawable, which ends its
		// present.
		let present = present.map(|mut drawable| {
			drawable.submit();
			drawable
		});
		self.send(Msg::Submit(commands, present))
	}

	fn read_texture(&self, texture: &GlTexture, rect: [u32; 4]) -> Result<Vec<u8>, Error> {
		self.ask(|reply| Msg::Read(Arc::clone(&texture.0), rect, reply))?
	}

	fn stopwatch(&self, laps: u32) -> Option<GlStopwatch> {
		(self.shared.features.timer != Timer::None).then(|| GlStopwatch(Arc::new(Watch::new(laps))))
	}

	fn wait(&self) {
		let _ = self.ask(Msg::Wait);
	}

	fn lost(&self) -> bool {
		self.shared.lost()
	}

	fn lost_reason(&self) -> Option<String> {
		self.shared.reason.lock().clone()
	}

	fn hangs(&self) -> u64 {
		self.shared.hangs.load(Ordering::Relaxed)
	}

	fn failures(&self) -> u64 {
		self.shared.failures.load(Ordering::Relaxed)
	}

	unsafe fn surface(&self, target: SurfaceTarget) -> Result<GlSurface, Error> {
		let window = match target {
			#[cfg(target_os = "linux")]
			SurfaceTarget::Wayland { surface, .. } => Window::Wayland { surface: surface.as_ptr() },
			#[cfg(target_os = "linux")]
			SurfaceTarget::Xcb { connection, window, .. } => {
				Window::Xcb { connection: connection.as_ptr(), window: window.get() }
			},
			#[cfg(target_os = "android")]
			SurfaceTarget::Window(window) => Window::Android { window: window.as_ptr() },
		};
		let wrong = match (self.egl.platform, window) {
			#[cfg(target_os = "linux")]
			(super::egl::Platform::Wayland, Window::Wayland { .. })
			| (super::egl::Platform::Xcb, Window::Xcb { .. }) => false,
			#[cfg(target_os = "android")]
			(super::egl::Platform::Android, Window::Android { .. }) => false,
			_ => true,
		};
		if wrong {
			return Err(Error::CreateSurface(format!(
				"the OpenGL device was opened for {:?} windows",
				self.egl.platform
			)));
		}
		// SAFETY: the window is live and outlives the surface (the caller's
		// contract).
		let config = unsafe { self.egl.window_config(window) }?;
		Ok(GlSurface {
			state:    Arc::new(SurfaceState::new(window, config)),
			tx:       self.tx.clone(),
			platform: self.egl.platform,
			texture:  None,
		})
	}
}

/// The buffer a binding reads: a buffer's, or a stream's.
fn source_buffer(source: &Source<'_, Gl>) -> Arc<BufferInner> {
	match source {
		Source::Buffer(buffer) => Arc::clone(&buffer.0),
		Source::Stream(stream) => Arc::clone(&stream.buffer),
	}
}

#[cfg(test)]
mod tests {
	use naga::ResourceBinding;

	use super::units;
	use crate::gpu::gl::translate::{Class, Slots};

	#[test]
	fn texture_units_take_the_sampler_either_stage_pairs_them_with() {
		let mut slots = Slots::default();
		slots.add(0, 0, Class::Uniform);
		slots.add(0, 4, Class::Texture);
		slots.add(0, 6, Class::Sampler);
		assert_eq!(slots.base(), [1, 0, 1, 1]);
		slots.add(1, 0, Class::Texture);
		let map = slots.into_map();
		let rb = |group, binding| ResourceBinding { group, binding };
		let pairs = [
			(rb(1, 0), None),
			(rb(0, 4), Some(rb(0, 6))),
			(rb(1, 0), Some(rb(0, 6))),
			(rb(9, 9), None),
		];
		assert_eq!(units(&map, pairs), [(1, Some(0)), (0, Some(0))]);
	}
}
