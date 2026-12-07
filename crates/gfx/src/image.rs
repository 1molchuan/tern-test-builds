//! CPU-side pixel buffers: uploads ([`ImageData`]), in-place updates of
//! their regions ([`ImageRegion`]) and readbacks ([`Image`]).

use stencil_color::{Rgba8, sampling::next_mip};

use crate::gpu::{Device, Texture, TextureWrite};

/// Encodes the sampling mode used by the primitive/composite shaders.
pub const fn shader_sampling(sampling: crate::Sampling) -> f32 {
	match sampling {
		crate::Sampling::Linear => 0.0,
		crate::Sampling::Nearest => 1.0,
		crate::Sampling::HighQuality => 2.0,
	}
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mipmaps {
	None,
	Immutable,
}

/// Upload one sprite's complete mip chain. Each sprite owns a texture so
/// neither the box filter nor hardware sampling can reach adjacent sprites.
pub fn upload_mips(
	device: &Device,
	texture: &Texture,
	size: [u32; 2],
	format: ImageFormat,
	bytes: &[u8],
) {
	fn write<const N: usize>(
		device: &Device,
		texture: &Texture,
		mut size: [u32; 2],
		base: &[[u8; N]],
	) {
		let mut level = next_mip(base, size);
		let mut mip = 1;
		while let Some((extent, pixels)) = level {
			size = extent;
			device.write_texture(
				texture,
				&TextureWrite { at: [0; 2], size, layer: 0, mip, stride: size[0] * N as u32 },
				pixels.as_flattened(),
			);
			level = next_mip(&pixels, size);
			mip += 1;
		}
	}
	match format {
		ImageFormat::Rgba8Premul => write(device, texture, size, bytes.as_chunks::<4>().0),
		ImageFormat::A8 => write(device, texture, size, bytes.as_chunks::<1>().0),
	}
}

/// Pixel layout of an [`ImageData`] upload.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
	/// 4 bytes per pixel, sRGB-encoded, premultiplied alpha.
	Rgba8Premul,
	/// 1 byte of coverage per pixel (vector masks, icons).
	A8,
}

impl ImageFormat {
	/// Bytes of one pixel.
	pub const fn bytes_per_pixel(self) -> usize {
		match self {
			Self::Rgba8Premul => 4,
			Self::A8 => 1,
		}
	}
}

/// Pixels to upload with
/// [`Renderer::upload_image`](crate::Renderer::upload_image).
///
/// Raw texel bytes, since the layout varies with [`ImageFormat`]: producers
/// of [`ImageFormat::Rgba8Premul`] build `Vec<PremulRgba8>` and hand it over
/// with `bytemuck::cast_vec`.
#[derive(Clone, Debug)]
pub struct ImageData {
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
	/// Pixel layout of `bytes`.
	pub format: ImageFormat,
	/// Tightly packed rows, top to bottom.
	pub bytes:  Vec<u8>,
}

/// A rectangle of an image's pixels, for rewriting them in place
/// ([`Renderer::update_image`](crate::Renderer::update_image)).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ImageRegion {
	/// Left edge, px from the image's left.
	pub x:      u32,
	/// Top edge, px from the image's top.
	pub y:      u32,
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
}

impl ImageRegion {
	/// Whether the region holds no pixel.
	pub const fn is_empty(&self) -> bool {
		self.width == 0 || self.height == 0
	}

	/// The part of the region an update can write: inside a `size` image,
	/// and only the rows that `len` bytes of pixels hold in full when the
	/// rows, of `bpp`-byte pixels, start `stride` bytes apart. Clipping keeps
	/// the top-left corner, so the clipped region's pixels start where the
	/// region's did. Empty when nothing is left, including when `stride` is
	/// shorter than a row of the clipped region.
	pub fn clip_to(self, size: [u32; 2], bpp: usize, len: usize, stride: usize) -> Self {
		let width = self.width.min(size[0].saturating_sub(self.x));
		let height = self.height.min(size[1].saturating_sub(self.y));
		let row = width as usize * bpp;
		let rows = if row == 0 || stride < row || len < row {
			0
		} else {
			(len - row) / stride + 1
		};
		let height = height.min(u32::try_from(rows).unwrap_or(u32::MAX));
		let width = if height == 0 { 0 } else { width };
		Self { width, height, ..self }
	}
}

/// A rendered frame read back from the GPU: straight-alpha sRGB pixels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
	/// Width in device px.
	pub width:  u32,
	/// Height in device px.
	pub height: u32,
	/// Rows top to bottom, `width × height` pixels.
	pub pixels: Vec<Rgba8>,
}

impl Image {
	/// The pixel at `(x, y)`.
	pub fn pixel(&self, x: u32, y: u32) -> Rgba8 {
		self.pixels[(y * self.width + x) as usize]
	}
}
