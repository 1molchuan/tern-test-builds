//! Prepares the gradient lattice and folded color transform of the GPU noise
//! shader.

use std::fmt;

use stencil_math::DVec2;

use crate::{
	Rect, Vec2,
	gpu_types::{TurbulenceParams, turbulence::*},
};

const RAND_M: i32 = 2_147_483_647;
const RAND_A: i32 = 16807;
const RAND_Q: i32 = 127_773;
const RAND_R: i32 = 2836;
const BLOCK: usize = 256;
/// The most octaves 8-bit output can show, plus one.
const MAX_OCTAVES: u32 = 9;

/// The color transform folded into a noise draw after the noise is quantized.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurbulenceColorMatrix {
	/// Columns multiplying straight RGBA.
	pub matrix: [[f32; 4]; 4],
	/// Offsets added after multiplication.
	pub bias:   [f32; 4],
	/// Whether the transform operates in linear RGB.
	pub linear: bool,
}

/// Source-local geometry and color settings for a noise draw.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurbulenceDesc {
	/// The area within the raster tile to fill, in user units.
	pub crop:         Rect,
	/// The base noise frequency in each axis, in cycles per user unit.
	pub frequency:    Vec2,
	/// How many octaves of noise to sum.
	pub octaves:      u32,
	/// The lattice's pseudorandom seed.
	pub seed:         i32,
	/// The optional tile size in whole user units, when the noise must repeat
	/// seamlessly.
	pub stitch_tile:  Option<[u32; 2]>,
	/// Whether to sum signed noise rather than turbulence from absolute values.
	pub fractal:      bool,
	/// Whether the noise produces linear RGB instead of sRGB.
	pub linear:       bool,
	/// An optional color transform folded into the same draw.
	pub color_matrix: Option<TurbulenceColorMatrix>,
}

/// A prepared noise source with a reusable shader lattice and source-local
/// crop.
pub struct Turbulence {
	crop:   Rect,
	params: TurbulenceParams,
}

impl fmt::Debug for Turbulence {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Turbulence")
			.field("crop", &self.crop)
			.field("freq", &self.params.freq)
			.field("octaves", &self.params.octaves)
			.field("flags", &self.params.flags)
			.finish_non_exhaustive()
	}
}

impl Turbulence {
	/// Builds a noise lattice and folds any color transform into its shader
	/// parameters.
	pub fn new(desc: TurbulenceDesc) -> Self {
		let mut flags = 0;
		if desc.fractal {
			flags |= FRACTAL;
		}
		if desc.linear {
			flags |= LINEAR;
		}
		let (matrix, bias) = if let Some(color_matrix) = desc.color_matrix {
			flags |= MATRIX;
			if color_matrix.linear {
				flags |= MATRIX_LINEAR;
			}
			(color_matrix.matrix, color_matrix.bias)
		} else {
			([[0.0; 4]; 4], [0.0; 4])
		};
		let mut freq = desc.frequency.to_array();
		let mut stitch = [0.0; 2];
		if let Some(tile) = desc.stitch_tile
			&& tile[0] > 0
			&& tile[1] > 0
		{
			flags |= STITCH;
			for ((f, s), tile) in freq.iter_mut().zip(&mut stitch).zip(tile) {
				let tile = tile as f32;
				*f = stitch_frequency(*f, tile);
				*s = (tile * *f + 0.5).floor();
			}
		}
		let (selector, gradients) = lattice(desc.seed);
		Self {
			crop:   desc.crop,
			params: TurbulenceParams {
				offset: Vec2::ZERO,
				scale: 1.0,
				octaves: desc.octaves.min(MAX_OCTAVES),
				freq: Vec2::from(freq),
				stitch: Vec2::from(stitch),
				flags,
				pad: [0; 3],
				matrix,
				bias,
				selector: bytemuck::cast(selector),
				gradients: bytemuck::cast(gradients),
			},
		}
	}

	/// Returns the source-local crop of the noise.
	pub const fn crop(&self) -> Rect {
		self.crop
	}

	/// Returns the base frequency after adjustment for a seamless tile, if
	/// specified.
	pub const fn frequency(&self) -> Vec2 {
		self.params.freq
	}

	/// Returns the stitch tile's dimensions in lattice cells, or zero without
	/// stitching.
	pub const fn stitch(&self) -> Vec2 {
		self.params.stitch
	}

	/// The shader parameters for a target whose top-left corner is `offset`
	/// device pixels from the source origin.
	pub(crate) const fn params(&self, offset: Vec2, scale: f32) -> TurbulenceParams {
		TurbulenceParams { offset, scale, ..self.params }
	}

	/// Returns the crop rounded out to full texels within the given device grid,
	/// or `None` when it is outside.
	pub fn scissor(&self, offset: Vec2, scale: f32, size: [u32; 2]) -> Option<[u32; 4]> {
		let c = self.crop;
		let x0 = ((c.x * scale).floor() - offset.x).max(0.0);
		let y0 = ((c.y * scale).floor() - offset.y).max(0.0);
		let x1 = ((c.right() * scale).ceil() - offset.x).min(size[0] as f32);
		let y1 = ((c.bottom() * scale).ceil() - offset.y).min(size[1] as f32);
		(x0 < x1 && y0 < y1).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
	}
}

/// Selects the nearer frequency (by ratio) fitting a whole number of lattice
/// cells into the tile.
fn stitch_frequency(freq: f32, tile: f32) -> f32 {
	if freq == 0.0 {
		return freq;
	}
	let lo = (tile * freq).floor() / tile;
	let hi = (tile * freq).ceil() / tile;
	if freq / lo < hi / freq { lo } else { hi }
}

/// The Park–Miller step used to populate the noise lattice.
const fn random(seed: i32) -> i32 {
	let r = RAND_A * (seed % RAND_Q) - RAND_R * (seed / RAND_Q);
	if r <= 0 { r + RAND_M } else { r }
}

/// Skia's lattice permutation and each channel's permuted, normalized gradients
/// as 16-bit fixed point.
fn lattice(mut seed: i32) -> ([u8; BLOCK], [[[u16; 2]; BLOCK]; 4]) {
	if seed <= 0 {
		seed = -(seed % (RAND_M - 1)) + 1;
	}
	if seed > RAND_M - 1 {
		seed = RAND_M - 1;
	}
	let mut selector = [0u8; BLOCK];
	let mut noise = [[[0u16; 2]; BLOCK]; 4];
	for channel in &mut noise {
		for (i, v) in channel.iter_mut().enumerate() {
			selector[i] = i as u8;
			for c in v {
				seed = random(seed);
				*c = (seed % (2 * BLOCK as i32)) as u16;
			}
		}
	}
	for i in (1..BLOCK).rev() {
		let k = selector[i];
		seed = random(seed);
		let j = (seed % BLOCK as i32) as usize;
		selector[i] = selector[j];
		selector[j] = k;
	}
	let mut gradients = [[[0u16; 2]; BLOCK]; 4];
	for (out, noise) in gradients.iter_mut().zip(&noise) {
		for (g, &s) in out.iter_mut().zip(&selector) {
			let dir = DVec2::from_array(
				noise[usize::from(s)].map(|v| f64::from((f32::from(v) - BLOCK as f32) / BLOCK as f32)),
			);
			// SkPoint::normalize scales in double precision; a zero vector stays
			// zero.
			let len = dir.length();
			let unit = if len == 0.0 { DVec2::ZERO } else { dir / len };
			let scaled = (unit + DVec2::ONE) * 32767.5 + DVec2::splat(0.5);
			*g = scaled.to_array().map(|v| v.floor() as u16);
		}
	}
	(selector, gradients)
}
