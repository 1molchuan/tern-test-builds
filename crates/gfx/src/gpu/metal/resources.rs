//! Textures, samplers, buffers and the bindings that group them.

use std::{ops::Range, sync::Arc};

use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_metal::{
	MTLBuffer, MTLDevice, MTLResource, MTLSamplerAddressMode, MTLSamplerDescriptor,
	MTLSamplerMinMagFilter, MTLSamplerMipFilter, MTLSamplerState, MTLStorageMode, MTLTexture,
	MTLTextureDescriptor, MTLTextureType, MTLTextureUsage,
};

use super::{
	Metal, Obj,
	device::{Shared, texel},
	stream::Current,
};
use crate::gpu::types::{
	Address, Bind, BufferDesc, Error, Filter, Format, SamplerDesc, Source, TextureDesc, Uses,
};

/// A texture, which is also its own view. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Texture {
	raw:    Obj<ProtocolObject<dyn MTLTexture>>,
	format: Format,
	/// Width and height of mip 0, layers and mips: what copies and writes
	/// are checked against.
	size:   [u32; 2],
	layers: u32,
	mips:   u32,
}

impl Texture {
	/// A texture of a drawable: one layer, one mip.
	pub(super) fn from_raw(raw: Obj<ProtocolObject<dyn MTLTexture>>, format: Format) -> Self {
		let size = [raw.width() as u32, raw.height() as u32];
		Self { raw, format, size, layers: 1, mips: 1 }
	}

	/// Whether the `size` texels from `at` of mip `mip` lie inside it, in
	/// layers `layers`.
	pub(super) fn holds(&self, at: [u32; 2], size: [u32; 2], layers: Range<u32>, mip: u32) -> bool {
		let fits = |axis: usize| {
			let extent = (self.size[axis] >> mip.min(31)).max(1);
			at[axis]
				.checked_add(size[axis])
				.is_some_and(|end| end <= extent)
		};
		mip < self.mips && layers.end <= self.layers && fits(0) && fits(1)
	}

	/// The Metal texture.
	pub(super) fn raw(&self) -> &ProtocolObject<dyn MTLTexture> {
		&self.raw
	}

	/// Its texel format.
	pub(super) const fn format(&self) -> Format {
		self.format
	}

	/// Its address, which tells textures apart while they live.
	pub(super) fn addr(&self) -> usize {
		self.raw.addr()
	}
}

/// A sampler. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Sampler(Retained<ProtocolObject<dyn MTLSamplerState>>);

impl Sampler {
	/// The Metal sampler.
	pub(super) fn raw(&self) -> &ProtocolObject<dyn MTLSamplerState> {
		&self.0
	}
}

/// A buffer whose contents stay until written. Cloning shares it.
#[derive(Clone, Debug)]
pub struct Buffer(Obj<ProtocolObject<dyn MTLBuffer>>);

impl Buffer {
	/// The Metal buffer.
	pub(super) fn raw(&self) -> &ProtocolObject<dyn MTLBuffer> {
		&self.0
	}
}

/// One resource of a group's bindings.
#[derive(Clone, Debug)]
pub(super) enum Bound {
	/// `size` bytes of a buffer from `offset`.
	Buffer { buffer: Buffer, offset: u64, size: u64 },
	/// `size` bytes from `offset` of the buffer a stream holds when bound.
	Stream { stream: Arc<Current>, offset: u64, size: u64 },
	/// A texture.
	Texture(Texture),
	/// A sampler.
	Sampler(Sampler),
}

impl Bound {
	/// The bytes a buffer binding spans: what a runtime-sized array in it
	/// counts its elements from.
	pub(super) const fn size(&self) -> u64 {
		match self {
			Self::Buffer { size, .. } | Self::Stream { size, .. } => *size,
			Self::Texture(_) | Self::Sampler(_) => 0,
		}
	}
}

/// The resources of one group, in its entries' order. Cloning shares them.
#[derive(Clone, Debug)]
pub struct Bindings(Arc<[Bound]>);

impl Bindings {
	/// The resources `binds` names.
	pub(super) fn new(binds: &[Bind<'_, Metal>]) -> Self {
		Self(
			binds
				.iter()
				.map(|bind| match bind {
					// A runtime-sized array counts its elements from the bound
					// size: never more than the buffer holds.
					Bind::Buffer { source: Source::Buffer(buffer), offset, size } => {
						let (offset, size) = within(buffer.raw().length() as u64, *offset, *size);
						Bound::Buffer { buffer: (*buffer).clone(), offset, size }
					},
					Bind::Buffer { source: Source::Stream(stream), offset, size } => {
						let (offset, size) = within(stream.size(), *offset, *size);
						Bound::Stream { stream: Arc::clone(stream.current()), offset, size }
					},
					Bind::Texture(texture) => Bound::Texture((*texture).clone()),
					Bind::Sampler(sampler) => Bound::Sampler((*sampler).clone()),
				})
				.collect(),
		)
	}

	/// Its resources, in the entries' order.
	pub(super) fn entries(&self) -> &[Bound] {
		&self.0
	}
}

/// `offset` and `size` limited to a buffer of `len` bytes.
const fn within(len: u64, offset: u64, size: u64) -> (u64, u64) {
	let offset = if offset < len { offset } else { len };
	let room = len - offset;
	(offset, if size < room { size } else { room })
}

/// A texture as `desc` describes it: private memory, or none for a
/// transient attachment where the GPU renders in tile memory.
pub(super) fn texture(shared: &Shared, desc: &TextureDesc<'_>) -> Result<Texture, Error> {
	let [width, height] = desc.size;
	let raw_desc = MTLTextureDescriptor::new();
	raw_desc.setTextureType(match (desc.layers, desc.samples > 1) {
		(Some(_), _) => MTLTextureType::Type2DArray,
		(None, true) => MTLTextureType::Type2DMultisample,
		(None, false) => MTLTextureType::Type2D,
	});
	raw_desc.setPixelFormat(texel(desc.format));
	// SAFETY: the front keeps sizes, layers, mips and samples within the
	// device's caps and above zero.
	unsafe {
		raw_desc.setWidth(width as usize);
		raw_desc.setHeight(height as usize);
		raw_desc.setArrayLength(desc.layers.unwrap_or(1) as usize);
		raw_desc.setMipmapLevelCount(desc.mips as usize);
		raw_desc.setSampleCount(desc.samples as usize);
	}
	let mut usage = MTLTextureUsage::Unknown;
	if desc.uses.contains(Uses::TARGET) {
		usage |= MTLTextureUsage::RenderTarget;
	}
	if desc.uses.contains(Uses::SAMPLED) {
		usage |= MTLTextureUsage::ShaderRead;
	}
	raw_desc.setUsage(usage);
	raw_desc.setStorageMode(if desc.uses.contains(Uses::TRANSIENT) && shared.memoryless {
		MTLStorageMode::Memoryless
	} else {
		MTLStorageMode::Private
	});
	let raw = shared
		.raw
		.newTextureWithDescriptor(&raw_desc)
		.ok_or_else(|| {
			Error::OutOfMemory(stencil_i18n::tr!(
				"error.texture_x",
				detail = desc.label.to_string(),
				width = width.to_string(),
				height = height.to_string(),
				detail_4 = format!("{:?}", desc.format)
			))
		})?;
	if let Some(label) = super::label(desc.label) {
		raw.setLabel(Some(&label));
	}
	Ok(Texture {
		raw:    Obj(raw),
		format: desc.format,
		size:   desc.size,
		layers: desc.layers.unwrap_or(1),
		mips:   desc.mips,
	})
}

/// A sampled texture of `size` [`Format::Bgra8`] texels that are
/// `surface`'s, which it reads in place: Metal writes nothing to it here.
/// The surface's storage on Apple GPUs, which share memory with the CPU;
/// managed (synchronized by the system) on the others.
#[cfg(target_os = "macos")]
pub(super) fn iosurface_texture(
	shared: &Shared,
	label: &str,
	surface: &objc2_io_surface::IOSurfaceRef,
	size: [u32; 2],
) -> Result<Texture, Error> {
	let [width, height] = size;
	let bytes = surface.bytes_per_element();
	if bytes != 4 {
		return Err(Error::Gpu(stencil_i18n::tr!(
			"error.texture_an_iosurface_of_byte_texels",
			label = label.to_string(),
			bytes = bytes.to_string()
		)));
	}
	let raw_desc = MTLTextureDescriptor::new();
	raw_desc.setTextureType(MTLTextureType::Type2D);
	raw_desc.setPixelFormat(texel(Format::Bgra8));
	// SAFETY: the front keeps the size within the device's caps and above
	// zero.
	unsafe {
		raw_desc.setWidth(width as usize);
		raw_desc.setHeight(height as usize);
	}
	raw_desc.setUsage(MTLTextureUsage::ShaderRead);
	raw_desc.setStorageMode(if shared.memoryless {
		MTLStorageMode::Shared
	} else {
		MTLStorageMode::Managed
	});
	let raw = shared
		.raw
		.newTextureWithDescriptor_iosurface_plane(&raw_desc, surface, 0)
		.ok_or_else(|| {
			Error::Gpu(stencil_i18n::tr!(
				"error.texture_metal_made_none_of_a_x_iosurface",
				label = label.to_string(),
				width = width.to_string(),
				height = height.to_string()
			))
		})?;
	if let Some(label) = super::label(label) {
		raw.setLabel(Some(&label));
	}
	Ok(Texture { raw: Obj(raw), format: Format::Bgra8, size, layers: 1, mips: 1 })
}

/// A sampler as `desc` describes it.
pub(super) fn sampler(shared: &Shared, desc: &SamplerDesc<'_>) -> Result<Sampler, Error> {
	let address = |address| match address {
		Address::Clamp => MTLSamplerAddressMode::ClampToEdge,
		Address::Repeat => MTLSamplerAddressMode::Repeat,
		Address::Mirror => MTLSamplerAddressMode::MirrorRepeat,
	};
	let filter = match desc.filter {
		Filter::Nearest => MTLSamplerMinMagFilter::Nearest,
		Filter::Linear => MTLSamplerMinMagFilter::Linear,
	};
	let raw_desc = MTLSamplerDescriptor::new();
	raw_desc.setSAddressMode(address(desc.address[0]));
	raw_desc.setTAddressMode(address(desc.address[1]));
	raw_desc.setMinFilter(filter);
	raw_desc.setMagFilter(filter);
	raw_desc.setMipFilter(match desc.mips {
		Filter::Nearest => MTLSamplerMipFilter::Nearest,
		Filter::Linear => MTLSamplerMipFilter::Linear,
	});
	raw_desc.setMaxAnisotropy(desc.anisotropy.max(1) as usize);
	if let Some(label) = super::label(desc.label) {
		raw_desc.setLabel(Some(&label));
	}
	shared
		.raw
		.newSamplerStateWithDescriptor(&raw_desc)
		.map(Sampler)
		.ok_or_else(|| {
			Error::Gpu(stencil_i18n::tr!("error.sampler_metal_made_none", detail = desc.label))
		})
}

/// A buffer as `desc` describes it, holding `contents` or zeros (Metal
/// zeroes new buffers), filled as it is made: nothing can have read it
/// yet.
pub(super) fn buffer(
	shared: &Shared,
	desc: &BufferDesc<'_>,
	contents: Option<&[u8]>,
) -> Result<Buffer, Error> {
	let options = shared.buffer_storage();
	let len = desc.size as usize;
	let made = match contents {
		Some(contents) if contents.len() != len => {
			return Err(Error::Gpu(format!(
				"buffer {}: {} bytes of contents for {len} bytes",
				desc.label,
				contents.len()
			)));
		},
		// SAFETY: `contents` is `len` bytes long (checked above), which Metal
		// copies.
		Some(contents) => unsafe {
			shared.raw.newBufferWithBytes_length_options(
				std::ptr::NonNull::from(contents).cast(),
				len,
				options,
			)
		},
		None => shared.raw.newBufferWithLength_options(len, options),
	};
	let raw = made.ok_or_else(|| {
		Error::OutOfMemory(stencil_i18n::tr!("error.buffer_bytes", detail = desc.label, len = len))
	})?;
	if let Some(label) = super::label(desc.label) {
		raw.setLabel(Some(&label));
	}
	Ok(Buffer(Obj(raw)))
}
