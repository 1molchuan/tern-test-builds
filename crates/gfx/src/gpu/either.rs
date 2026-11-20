//! Two backends behind one: [`Either`] is the backend of targets where the
//! adapter decides the API (Vulkan or OpenGL on Linux and Android). Pairs
//! nest: Windows draws with Direct3D 11, Vulkan or OpenGL, a pair whose
//! second backend is the pair of the other two. Its adapters are both
//! backends' (on Windows, the fallbacks' only when needed: [`Listing`]),
//! its device is the one that opened, and every resource and call goes to
//! that device's backend.

use std::{ops::Range, sync::Arc};

use super::{
	backend::{Adapter, Backend, Commands, Device, Drawable, Stopwatch, Stream, Surface, Wait},
	faults::Faults,
	types::{
		Acquired, AdapterInfo, Bind, BufferDesc, BufferUses, Caps, Error, Handles, InstanceDesc, Lap,
		LayoutDesc, PassDesc, PipelineDesc, SamplerDesc, Source, Stamp, SurfaceCaps, SurfaceConfig,
		SurfaceTarget, TextureCopy, TextureDesc, TextureWrite,
	},
};
use crate::{Apis, gpu::Api};

/// A value of one of two backends, or (as a [`Backend`]) the two of them.
#[derive(Clone, Copy, Debug)]
pub enum Either<A, B> {
	/// The first backend's.
	A(A),
	/// The second backend's.
	B(B),
}

/// The APIs a backend draws with, known before it lists adapters (which
/// loads drivers): what a pair matches `STENCIL_GPU_API` against.
pub trait Draws {
	/// Whether it draws with `api`.
	fn draws(api: Api) -> bool;
}

/// A backend that can be either side of an [`Either`].
pub trait Pairable: Backend + Draws {}
impl<T: Backend + Draws> Pairable for T {}

impl<A: Draws, B: Draws> Draws for Either<A, B> {
	fn draws(api: Api) -> bool {
		A::draws(api) || B::draws(api)
	}
}

#[cfg(windows)]
impl Draws for super::d3d11::Direct3D11 {
	fn draws(api: Api) -> bool {
		api == Api::Direct3D11
	}
}

#[cfg(any(target_os = "linux", target_os = "android", windows))]
impl Draws for super::vulkan::Vulkan {
	fn draws(api: Api) -> bool {
		api == Api::Vulkan
	}
}

#[cfg(any(target_os = "linux", target_os = "android", windows))]
impl Draws for super::gl::Gl {
	fn draws(api: Api) -> bool {
		api.is_gl()
	}
}

#[cfg(test)]
impl Draws for super::trace::Trace {
	fn draws(_: Api) -> bool {
		false
	}
}

/// Every API, for asking a backend which it draws with.
const APIS: [Api; 6] =
	[Api::Metal, Api::Direct3D11, Api::Vulkan, Api::OpenGl, Api::OpenGlEs, Api::WebGpu];

/// Whether `named` (`STENCIL_GPU_API`'s APIs) names an API of a backend
/// that `draws` with it.
fn names(named: Option<Apis>, draws: fn(Api) -> bool) -> bool {
	named.is_some_and(|named| {
		APIS
			.into_iter()
			.any(|api| draws(api) && named.contains(api))
	})
}

/// Which of a pair's two backends list adapters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Listing {
	/// Both: on Linux and Android the adapter decides the API, and the ranking
	/// sees every adapter of both.
	Both,
	/// The second only where the first lists none: Windows draws with the
	/// system's own API (Direct3D 11), then Vulkan, then OpenGL, and a launch
	/// that draws with the first never loads the others' drivers.
	Fallback,
	/// Those `STENCIL_GPU_API` names, whether the first and whether the
	/// second (Windows).
	Named(bool, bool),
}

impl Listing {
	/// The listing of a pair of `first` and `second` (their [`Draws::draws`])
	/// on Windows (`fallback`) or elsewhere, `named` being the APIs
	/// `STENCIL_GPU_API` names.
	fn of(
		fallback: bool,
		named: Option<Apis>,
		first: fn(Api) -> bool,
		second: fn(Api) -> bool,
	) -> Self {
		if !fallback {
			return Self::Both;
		}
		match (names(named, first), names(named, second)) {
			(false, false) => Self::Fallback,
			(first, second) => Self::Named(first, second),
		}
	}

	/// Whether the first backend lists.
	const fn first(self) -> bool {
		!matches!(self, Self::Named(false, _))
	}

	/// Whether the second backend lists, the first having listed `listed`
	/// adapters.
	const fn second(self, listed: usize) -> bool {
		match self {
			Self::Both => true,
			Self::Fallback => listed == 0,
			Self::Named(_, second) => second,
		}
	}
}

/// Every resource a device is handed was made by that device, so by its
/// backend.
#[cold]
fn foreign() -> ! {
	panic!("a gpu resource was used with another backend's device")
}

impl<A, B> Either<A, B> {
	/// The first backend's value.
	///
	/// # Panics
	/// When it is the second's: resources of two devices were mixed.
	fn a(&self) -> &A {
		match self {
			Self::A(a) => a,
			Self::B(_) => foreign(),
		}
	}

	/// The second backend's value.
	///
	/// # Panics
	/// When it is the first's: resources of two devices were mixed.
	fn b(&self) -> &B {
		match self {
			Self::A(_) => foreign(),
			Self::B(b) => b,
		}
	}
}

impl<A: Backend, B: Backend> Handles for Either<A, B> {
	type Buffer = Either<A::Buffer, B::Buffer>;
	type Layout = Either<A::Layout, B::Layout>;
	type Sampler = Either<A::Sampler, B::Sampler>;
	type Shader = Either<A::Shader, B::Shader>;
	type Stopwatch = Either<A::Stopwatch, B::Stopwatch>;
	type Stream = Either<A::Stream, B::Stream>;
	type Texture = Either<A::Texture, B::Texture>;
}

impl<A: Pairable, B: Pairable> Backend for Either<A, B> {
	type Adapter = Either<A::Adapter, B::Adapter>;
	type Bindings = Either<A::Bindings, B::Bindings>;
	type Commands = Either<A::Commands, B::Commands>;
	type Device = Either<A::Device, B::Device>;
	type Drawable = Either<A::Drawable, B::Drawable>;
	type Pipeline = Either<A::Pipeline, B::Pipeline>;
	type Surface = Either<A::Surface, B::Surface>;

	/// The first backend's adapters, then the second's, as the pair's
	/// [`Listing`] says. (This module's own tests list both.)
	fn adapters(desc: InstanceDesc) -> Wait<'static, Vec<Self::Adapter>> {
		Box::pin(async move {
			let fallback = cfg!(all(windows, not(test)));
			let listing = Listing::of(fallback, crate::named_apis(), A::draws, B::draws);
			let mut adapters: Vec<Self::Adapter> = Vec::new();
			if listing.first() {
				adapters.extend(A::adapters(desc).await.into_iter().map(Either::A));
			}
			if listing.second(adapters.len()) {
				adapters.extend(B::adapters(desc).await.into_iter().map(Either::B));
			}
			adapters
		})
	}
}

impl<A: Pairable, B: Pairable> Adapter<Either<A, B>> for Either<A::Adapter, B::Adapter> {
	fn info(&self) -> &AdapterInfo {
		match self {
			Self::A(adapter) => adapter.info(),
			Self::B(adapter) => adapter.info(),
		}
	}

	fn open(&self, faults: Arc<Faults>) -> Wait<'_, Result<Either<A::Device, B::Device>, Error>> {
		Box::pin(async move {
			match self {
				Self::A(adapter) => adapter.open(faults).await.map(Either::A),
				Self::B(adapter) => adapter.open(faults).await.map(Either::B),
			}
		})
	}
}

/// The descriptors of the two-backend device as one side's, written once
/// for each side: `$side` is the accessor of that side's value.
macro_rules! narrow {
	($pass:ident, $pipeline:ident, $binds:ident, $copy:ident, $side:ident, $T:ident) => {
		fn $pass<'a, A: Backend, B: Backend>(desc: &PassDesc<'a, Either<A, B>>) -> PassDesc<'a, $T> {
			PassDesc {
				label:   desc.label,
				color:   desc.color.$side(),
				resolve: desc.resolve.map(Either::$side),
				depth:   desc.depth.map(Either::$side),
				load:    desc.load,
				store:   desc.store,
				area:    desc.area,
				stamp:   desc.stamp.map(|stamp| Stamp {
					watch: stamp.watch.$side(),
					lap:   stamp.lap,
					begin: stamp.begin,
					end:   stamp.end,
				}),
			}
		}

		fn $pipeline<'a, A: Backend, B: Backend>(
			desc: &PipelineDesc<'a, Either<A, B>>,
		) -> PipelineDesc<'a, $T> {
			PipelineDesc {
				label:             desc.label,
				layout:            desc.layout.$side(),
				shader:            desc.shader.$side(),
				vertex:            desc.vertex,
				fragment:          desc.fragment,
				constants:         desc.constants,
				buffers:           desc.buffers,
				topology:          desc.topology,
				cull:              desc.cull,
				format:            desc.format,
				blend:             desc.blend,
				depth:             desc.depth,
				samples:           desc.samples,
				alpha_to_coverage: desc.alpha_to_coverage,
			}
		}

		fn $binds<'a, A: Backend, B: Backend>(binds: &[Bind<'a, Either<A, B>>]) -> Vec<Bind<'a, $T>> {
			binds
				.iter()
				.map(|bind| match bind {
					Bind::Buffer { source, offset, size } => Bind::Buffer {
						source: match source {
							Source::Buffer(buffer) => Source::Buffer(buffer.$side()),
							Source::Stream(stream) => Source::Stream(stream.$side()),
						},
						offset: *offset,
						size:   *size,
					},
					Bind::Texture(texture) => Bind::Texture(texture.$side()),
					Bind::Sampler(sampler) => Bind::Sampler(sampler.$side()),
				})
				.collect()
		}

		fn $copy<'a, A: Backend, B: Backend>(
			copy: &TextureCopy<'a, Either<A, B>>,
		) -> TextureCopy<'a, $T> {
			TextureCopy {
				src:    copy.src.$side(),
				src_at: copy.src_at,
				dst:    copy.dst.$side(),
				dst_at: copy.dst_at,
				size:   copy.size,
				layers: copy.layers,
			}
		}
	};
}

narrow!(pass_a, pipeline_a, binds_a, copy_a, a, A);
narrow!(pass_b, pipeline_b, binds_b, copy_b, b, B);

/// Runs the same call on whichever backend's device this is.
macro_rules! each {
	($self:ident, $device:ident => $a:expr, $b:expr) => {
		match $self {
			Either::A($device) => $a,
			Either::B($device) => $b,
		}
	};
}

impl<A: Pairable, B: Pairable> Device<Either<A, B>> for Either<A::Device, B::Device> {
	fn caps(&self) -> Caps {
		each!(self, device => device.caps(), device.caps())
	}

	fn texture(&self, desc: &TextureDesc<'_>) -> Result<Either<A::Texture, B::Texture>, Error> {
		each!(self, device => device.texture(desc).map(Either::A), device.texture(desc).map(Either::B))
	}

	fn sampler(&self, desc: &SamplerDesc<'_>) -> Result<Either<A::Sampler, B::Sampler>, Error> {
		each!(self, device => device.sampler(desc).map(Either::A), device.sampler(desc).map(Either::B))
	}

	fn buffer(
		&self,
		desc: &BufferDesc<'_>,
		contents: Option<&[u8]>,
	) -> Result<Either<A::Buffer, B::Buffer>, Error> {
		each!(self, device =>
			device.buffer(desc, contents).map(Either::A),
			device.buffer(desc, contents).map(Either::B))
	}

	fn stream(
		&self,
		label: &str,
		size: u64,
		uses: BufferUses,
	) -> Result<Either<A::Stream, B::Stream>, Error> {
		each!(self, device =>
			device.stream(label, size, uses).map(Either::A),
			device.stream(label, size, uses).map(Either::B))
	}

	fn shader(&self, label: &str, wgsl: &str) -> Result<Either<A::Shader, B::Shader>, Error> {
		each!(self, device =>
			device.shader(label, wgsl).map(Either::A),
			device.shader(label, wgsl).map(Either::B))
	}

	fn layout(&self, desc: &LayoutDesc<'_>) -> Result<Either<A::Layout, B::Layout>, Error> {
		each!(self, device => device.layout(desc).map(Either::A), device.layout(desc).map(Either::B))
	}

	fn pipeline(
		&self,
		desc: &PipelineDesc<'_, Either<A, B>>,
	) -> Result<Either<A::Pipeline, B::Pipeline>, Error> {
		each!(self, device =>
			device.pipeline(&pipeline_a(desc)).map(Either::A),
			device.pipeline(&pipeline_b(desc)).map(Either::B))
	}

	fn bindings(
		&self,
		layout: &Either<A::Layout, B::Layout>,
		group: u32,
		binds: &[Bind<'_, Either<A, B>>],
	) -> Result<Either<A::Bindings, B::Bindings>, Error> {
		each!(self, device =>
			device.bindings(layout.a(), group, &binds_a(binds)).map(Either::A),
			device.bindings(layout.b(), group, &binds_b(binds)).map(Either::B))
	}

	fn write_texture(
		&self,
		texture: &Either<A::Texture, B::Texture>,
		to: &TextureWrite,
		texels: &[u8],
	) -> Result<(), Error> {
		each!(self, device =>
			device.write_texture(texture.a(), to, texels),
			device.write_texture(texture.b(), to, texels))
	}

	fn write_buffer(
		&self,
		buffer: &Either<A::Buffer, B::Buffer>,
		offset: u64,
		bytes: &[u8],
	) -> Result<(), Error> {
		each!(self, device =>
			device.write_buffer(buffer.a(), offset, bytes),
			device.write_buffer(buffer.b(), offset, bytes))
	}

	fn commands(&self) -> Result<Either<A::Commands, B::Commands>, Error> {
		each!(self, device => device.commands().map(Either::A), device.commands().map(Either::B))
	}

	fn submit(
		&self,
		commands: impl IntoIterator<Item = Either<A::Commands, B::Commands>>,
		present: Option<Either<A::Drawable, B::Drawable>>,
	) -> Result<(), Error> {
		match self {
			Self::A(device) => device.submit(
				commands.into_iter().map(|commands| match commands {
					Either::A(commands) => commands,
					Either::B(_) => foreign(),
				}),
				present.map(|drawable| match drawable {
					Either::A(drawable) => drawable,
					Either::B(_) => foreign(),
				}),
			),
			Self::B(device) => device.submit(
				commands.into_iter().map(|commands| match commands {
					Either::A(_) => foreign(),
					Either::B(commands) => commands,
				}),
				present.map(|drawable| match drawable {
					Either::A(_) => foreign(),
					Either::B(drawable) => drawable,
				}),
			),
		}
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn read_texture(
		&self,
		texture: &Either<A::Texture, B::Texture>,
		rect: [u32; 4],
	) -> Result<Vec<u8>, Error> {
		each!(self, device =>
			device.read_texture(texture.a(), rect),
			device.read_texture(texture.b(), rect))
	}

	fn stopwatch(&self, laps: u32) -> Option<Either<A::Stopwatch, B::Stopwatch>> {
		each!(self, device =>
			device.stopwatch(laps).map(Either::A),
			device.stopwatch(laps).map(Either::B))
	}

	#[cfg(not(target_arch = "wasm32"))]
	fn wait(&self) {
		each!(self, device => device.wait(), device.wait());
	}

	fn lost(&self) -> bool {
		each!(self, device => device.lost(), device.lost())
	}

	fn lost_reason(&self) -> Option<String> {
		each!(self, device => device.lost_reason(), device.lost_reason())
	}

	fn hangs(&self) -> u64 {
		each!(self, device => device.hangs(), device.hangs())
	}

	fn failures(&self) -> u64 {
		each!(self, device => device.failures(), device.failures())
	}

	fn allocated(&self) -> Option<u64> {
		each!(self, device => device.allocated(), device.allocated())
	}

	unsafe fn surface(
		&self,
		target: SurfaceTarget,
	) -> Result<Either<A::Surface, B::Surface>, Error> {
		match self {
			// SAFETY: the caller's contract is this function's.
			Self::A(device) => unsafe { device.surface(target) }.map(Either::A),
			// SAFETY: as above.
			Self::B(device) => unsafe { device.surface(target) }.map(Either::B),
		}
	}
}

impl<A: Pairable, B: Pairable> Commands<Either<A, B>> for Either<A::Commands, B::Commands> {
	fn begin_pass(&mut self, desc: &PassDesc<'_, Either<A, B>>) {
		each!(self, commands =>
			commands.begin_pass(&pass_a(desc)),
			commands.begin_pass(&pass_b(desc)));
	}

	fn end_pass(&mut self) {
		each!(self, commands => commands.end_pass(), commands.end_pass());
	}

	fn viewport(&mut self, rect: [f32; 4]) {
		each!(self, commands => commands.viewport(rect), commands.viewport(rect));
	}

	fn scissor(&mut self, rect: [u32; 4]) {
		each!(self, commands => commands.scissor(rect), commands.scissor(rect));
	}

	fn pipeline(&mut self, pipeline: &Either<A::Pipeline, B::Pipeline>) {
		each!(self, commands =>
			commands.pipeline(pipeline.a()),
			commands.pipeline(pipeline.b()));
	}

	fn bind(&mut self, group: u32, bindings: &Either<A::Bindings, B::Bindings>, offsets: &[u32]) {
		each!(self, commands =>
			commands.bind(group, bindings.a(), offsets),
			commands.bind(group, bindings.b(), offsets));
	}

	fn vertices(&mut self, slot: u32, buffer: &Either<A::Buffer, B::Buffer>, offset: u64) {
		each!(self, commands =>
			commands.vertices(slot, buffer.a(), offset),
			commands.vertices(slot, buffer.b(), offset));
	}

	fn indices(&mut self, buffer: &Either<A::Buffer, B::Buffer>, offset: u64) {
		each!(self, commands =>
			commands.indices(buffer.a(), offset),
			commands.indices(buffer.b(), offset));
	}

	fn draw(&mut self, vertices: Range<u32>, instances: Range<u32>) {
		each!(self, commands =>
			commands.draw(vertices, instances),
			commands.draw(vertices, instances));
	}

	fn draw_indexed(&mut self, indices: Range<u32>, base_vertex: i32, instances: Range<u32>) {
		each!(self, commands =>
			commands.draw_indexed(indices, base_vertex, instances),
			commands.draw_indexed(indices, base_vertex, instances));
	}

	fn copy(&mut self, copy: &TextureCopy<'_, Either<A, B>>) {
		each!(self, commands => commands.copy(&copy_a(copy)), commands.copy(&copy_b(copy)));
	}
}

impl<A: Stream, B: Stream> Stream for Either<A, B> {
	fn write(&mut self, len: u64, fill: impl FnOnce(&mut [u8])) -> Result<(), Error> {
		each!(self, stream => stream.write(len, fill), stream.write(len, fill))
	}
}

impl<A: Stopwatch, B: Stopwatch> Stopwatch for Either<A, B> {
	fn lap(&self, lap: u32) -> Lap {
		each!(self, watch => watch.lap(lap), watch.lap(lap))
	}
}

impl<A: Pairable, B: Pairable> Surface<Either<A, B>> for Either<A::Surface, B::Surface> {
	fn caps(&self) -> SurfaceCaps {
		each!(self, surface => surface.caps(), surface.caps())
	}

	fn configure(&mut self, config: &SurfaceConfig) -> Result<(), Error> {
		each!(self, surface => surface.configure(config), surface.configure(config))
	}

	fn acquire(&mut self) -> Acquired<Either<A::Drawable, B::Drawable>> {
		each!(self, surface => surface.acquire().map(Either::A), surface.acquire().map(Either::B))
	}
}

impl<A: Pairable, B: Pairable> Drawable<Either<A, B>> for Either<A::Drawable, B::Drawable> {
	fn texture(&self) -> Either<A::Texture, B::Texture> {
		each!(self, drawable => Either::A(drawable.texture()), Either::B(drawable.texture()))
	}

	fn set_damage(&mut self, damage: Option<Vec<[u32; 4]>>) {
		each!(self, drawable => drawable.set_damage(damage), drawable.set_damage(damage));
	}
}

#[cfg(test)]
mod tests {
	use super::{Draws, Either, Listing};
	use crate::{
		Apis,
		gpu::{
			Adapter, Api, Format, InstanceDesc, Load, PassDesc, TextureDesc, Uses,
			trace::{Call, Trace},
		},
	};

	/// Stand-ins for Windows' three backends.
	struct D3d;
	struct Vk;
	struct Gl;

	impl Draws for D3d {
		fn draws(api: Api) -> bool {
			api == Api::Direct3D11
		}
	}

	impl Draws for Vk {
		fn draws(api: Api) -> bool {
			api == Api::Vulkan
		}
	}

	impl Draws for Gl {
		fn draws(api: Api) -> bool {
			api.is_gl()
		}
	}

	/// The listings of Windows' outer pair (Direct3D 11 and the fallbacks)
	/// and inner pair (Vulkan and OpenGL) for `STENCIL_GPU_API=names`.
	fn windows(names: Option<&str>) -> (Listing, Listing) {
		let named = names.and_then(Apis::named);
		(
			Listing::of(true, named, D3d::draws, Either::<Vk, Gl>::draws),
			Listing::of(true, named, Vk::draws, Gl::draws),
		)
	}

	#[test]
	fn windows_lists_its_fallbacks_only_where_those_before_list_none() {
		let (outer, inner) = windows(None);
		assert!(outer.first() && !outer.second(1) && outer.second(0));
		// No Direct3D 11 adapter: Vulkan, and OpenGL only without Vulkan.
		assert!(inner.first() && !inner.second(2) && inner.second(0));
		// A list naming nothing this system draws with changes nothing.
		assert_eq!(windows(Some("metal")), (outer, inner));
	}

	#[test]
	fn a_named_api_is_listed_alone_and_unnamed_drivers_stay_unloaded() {
		let (outer, inner) = windows(Some("vulkan"));
		assert!(!outer.first() && outer.second(0));
		assert!(inner.first() && !inner.second(0));
		let (outer, inner) = windows(Some("gl"));
		assert!(!outer.first() && outer.second(0));
		assert!(!inner.first() && inner.second(0));
		// Direct3D 11 beside a fallback: both, whatever Direct3D 11 lists.
		let (outer, inner) = windows(Some("d3d11,vulkan"));
		assert!(outer.first() && outer.second(3));
		assert!(inner.first() && !inner.second(0));
		let (outer, _) = windows(Some("d3d11"));
		assert!(outer.first() && !outer.second(0));
	}

	#[test]
	fn linux_and_android_list_both_backends_always() {
		let named = Apis::named("gl");
		for listing in [
			Listing::of(false, None, Vk::draws, Gl::draws),
			Listing::of(false, named, Vk::draws, Gl::draws),
		] {
			assert_eq!(listing, Listing::Both);
			assert!(listing.first() && listing.second(2));
		}
	}

	#[test]
	fn a_device_of_either_backend_takes_every_call_itself() {
		type Two = Either<Trace, Trace>;
		let adapters = pollster::block_on(Adapter::<Two>::list(InstanceDesc::default()));
		// One adapter of each backend, the first backend's first.
		assert_eq!(adapters.len(), 2);
		let device = pollster::block_on(adapters[1].open()).unwrap();
		let color = device.texture(&TextureDesc::new("color", Format::Rgba8, [4, 4], Uses::TARGET));
		let mut commands = device.commands();
		drop(commands.pass(&PassDesc::new("pass", &color, Load::Load)));
		device.submit([commands], None);
		let Either::B(second) = &device.0.raw else {
			panic!("the second adapter opens the second backend's device");
		};
		assert_eq!(second.calls(), [Call::BeginPass, Call::EndPass, Call::Submit(1)]);
	}
}
