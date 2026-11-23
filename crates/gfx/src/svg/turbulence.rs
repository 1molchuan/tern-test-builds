//! The SVG noise idiom `<rect filter="url(#n)"/>` with
//! `<filter><feTurbulence/>[<feColorMatrix/>]</filter>` (the page's canvas
//! grain), drawn on the GPU the way Chrome draws it.
//!
//! Blink hands `feTurbulence` to Skia's Perlin noise shader and turns the
//! color matrix and every `color-interpolation-filters` change into color
//! filters. Skia evaluates the noise in user units at `(device px + 0.5) /
//! scale + 0.5`, stores it as 8-bit premultiplied color, crops it to the
//! primitive subregion (rounded out to device px) and folds the color
//! filters into the one draw of that result. [`Turbulence`] carries that
//! recipe for `shaders/turbulence.wgsl`, which
//! [`Canvas::render_turbulence`](crate::canvas::Canvas::render_turbulence)
//! draws into an SVG raster image.

use std::fmt;

use stencil_math::DVec2;
use usvg::filter::{ColorInterpolation, ColorMatrixKind, Input, Kind, TurbulenceKind};

use crate::{
	Rect, Vec2,
	gpu_types::{TurbulenceParams, turbulence::*},
};

const RAND_M: i32 = 2_147_483_647;
const RAND_A: i32 = 16807;
const RAND_Q: i32 = 127_773;
const RAND_R: i32 = 2836;
/// Skia's lattice size.
const BLOCK: usize = 256;
/// Blink's octave cap (the most 8-bit output can show, plus one).
const MAX_OCTAVES: u32 = 9;

/// A detected noise filter: the noise shader's parameters but where it
/// draws, and the crop.
pub struct Turbulence {
	/// The turbulence subregion within the filter region, user units.
	crop:   Rect,
	/// Every parameter but `offset` and `scale`.
	params: TurbulenceParams,
}

impl fmt::Debug for Turbulence {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Turbulence")
			.field("crop", &self.crop)
			.field("octaves", &self.params.octaves)
			.field("flags", &self.params.flags)
			.finish_non_exhaustive()
	}
}

impl Turbulence {
	/// Finds the idiom: one filtered group (identity transform) holding the
	/// only content, whose filter is `feTurbulence` optionally followed by an
	/// `feColorMatrix` on its result over the same subregion. `None` sends
	/// the tree to resvg.
	pub(crate) fn detect(tree: &usvg::Tree) -> Option<Self> {
		let mut group = tree.root();
		while group.filters().is_empty() {
			let [usvg::Node::Group(child)] = group.children() else {
				return None;
			};
			group = child;
		}
		let [filter] = group.filters() else {
			return None;
		};
		if !group.abs_transform().is_identity() {
			return None;
		}
		let (first, rest) = filter.primitives().split_first()?;
		let Kind::Turbulence(t) = first.kind() else {
			return None;
		};
		let mut flags = 0;
		if t.kind() == TurbulenceKind::FractalNoise {
			flags |= FRACTAL;
		}
		if first.color_interpolation() == ColorInterpolation::LinearRGB {
			flags |= LINEAR;
		}
		let (mut matrix, mut bias) = ([[0.0; 4]; 4], [0.0; 4]);
		match rest {
			[] => {},
			[p] => {
				let Kind::ColorMatrix(m) = p.kind() else {
					return None;
				};
				if !matches!(m.input(), Input::Reference(r) if r == first.result())
					|| p.rect() != first.rect()
				{
					return None;
				}
				let values = color_matrix(m.kind())?;
				for (row, k) in values.as_chunks::<5>().0.iter().enumerate() {
					for (column, &v) in matrix.iter_mut().zip(k) {
						column[row] = v;
					}
					bias[row] = k[4];
				}
				flags |= MATRIX;
				if p.color_interpolation() == ColorInterpolation::LinearRGB {
					flags |= MATRIX_LINEAR;
				}
			},
			_ => return None,
		}
		let region = first.rect();
		let rect = |r: usvg::NonZeroRect| Rect::new(r.x(), r.y(), r.width(), r.height());
		let crop = rect(region).intersect(&rect(filter.rect()));
		if crop.is_empty() {
			return None;
		}
		// Blink's stitch tile: the subregion's size, truncated to whole units.
		let tile = [region.width() as i32, region.height() as i32];
		let mut freq = [t.base_frequency_x().get(), t.base_frequency_y().get()];
		let mut stitch = [0.0; 2];
		if t.stitch_tiles() && tile[0] > 0 && tile[1] > 0 {
			flags |= STITCH;
			for ((f, s), tile) in freq.iter_mut().zip(&mut stitch).zip(tile) {
				let tile = tile as f32;
				*f = stitch_frequency(*f, tile);
				*s = (tile * *f + 0.5).floor();
			}
		}
		let (selector, gradients) = lattice(t.seed());
		Some(Self {
			crop,
			params: TurbulenceParams {
				offset: Vec2::ZERO,
				scale: 1.0,
				octaves: t.num_octaves().min(MAX_OCTAVES),
				freq: Vec2::from(freq),
				stitch: Vec2::from(stitch),
				flags,
				pad: [0; 3],
				matrix,
				bias,
				selector: bytemuck::cast(selector),
				gradients: bytemuck::cast(gradients),
			},
		})
	}

	/// The shader's parameters for a target whose top-left texel corner sits
	/// `offset` device px from the SVG origin, `scale` device px per unit.
	pub(crate) const fn params(&self, offset: Vec2, scale: f32) -> TurbulenceParams {
		TurbulenceParams { offset, scale, ..self.params }
	}

	/// The texels (x, y, width, height) of a `size` target placed like
	/// [`Self::params`] that the crop covers, rounded out to whole device
	/// px; `None` when it covers none.
	pub(crate) fn scissor(&self, offset: Vec2, scale: f32, size: [u32; 2]) -> Option<[u32; 4]> {
		let c = self.crop;
		let x0 = ((c.x * scale).floor() - offset.x).max(0.0);
		let y0 = ((c.y * scale).floor() - offset.y).max(0.0);
		let x1 = ((c.right() * scale).ceil() - offset.x).min(size[0] as f32);
		let y1 = ((c.bottom() * scale).ceil() - offset.y).min(size[1] as f32);
		(x0 < x1 && y0 < y1).then_some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
	}
}

/// A color matrix kind as row-major 4×5 values, as Blink builds them.
fn color_matrix(kind: &ColorMatrixKind) -> Option<[f32; 20]> {
	match kind {
		ColorMatrixKind::Matrix(v) => v.as_array().copied(),
		ColorMatrixKind::Saturate(s) => {
			let s = s.get();
			Some([
				0.213 + 0.787 * s,
				0.715 - 0.715 * s,
				0.072 - 0.072 * s,
				0.0,
				0.0,
				0.213 - 0.213 * s,
				0.715 + 0.285 * s,
				0.072 - 0.072 * s,
				0.0,
				0.0,
				0.213 - 0.213 * s,
				0.715 - 0.715 * s,
				0.072 + 0.928 * s,
				0.0,
				0.0,
				0.0,
				0.0,
				0.0,
				1.0,
				0.0,
			])
		},
		ColorMatrixKind::HueRotate(_) | ColorMatrixKind::LuminanceToAlpha => None,
	}
}

/// Skia's stitching frequency: the nearer (by ratio) of the frequencies
/// fitting a whole number of lattice cells into `tile`.
fn stitch_frequency(freq: f32, tile: f32) -> f32 {
	if freq == 0.0 {
		return freq;
	}
	let lo = (tile * freq).floor() / tile;
	let hi = (tile * freq).ceil() / tile;
	if freq / lo < hi / freq { lo } else { hi }
}

/// The spec's Park–Miller step.
const fn random(seed: i32) -> i32 {
	let r = RAND_A * (seed % RAND_Q) - RAND_R * (seed / RAND_Q);
	if r <= 0 { r + RAND_M } else { r }
}

/// Skia's `PaintingData` tables for `seed`: the lattice permutation, and
/// each channel's gradients permuted by it, normalized and stored as 16-bit
/// fixed point (`(g + 1) * 32767.5`).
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
			// SkPoint::normalize scales in double precision; a zero vector
			// stays zero.
			let len = dir.length();
			let unit = if len == 0.0 { DVec2::ZERO } else { dir / len };
			let scaled = (unit + DVec2::ONE) * 32767.5 + DVec2::splat(0.5);
			*g = scaled.to_array().map(|v| v.floor() as u16);
		}
	}
	(selector, gradients)
}

#[cfg(test)]
mod tests {
	use super::*;

	fn detect(src: &str) -> Option<Turbulence> {
		Turbulence::detect(&usvg::Tree::from_str(src, &usvg::Options::default()).unwrap())
	}

	#[test]
	fn stitches_over_the_default_filter_region() {
		let t = detect(
			"<svg xmlns='http://www.w3.org/2000/svg' width='180' height='180'><filter \
			 id='n'><feTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='2' \
			 stitchTiles='stitch'/><feColorMatrix values='0 0 0 0 .1  0 0 0 0 .1  0 0 0 0 .14  .16 0 \
			 0 0 0'/></filter><rect width='100%' height='100%' filter='url(#n)'/></svg>",
		)
		.unwrap();
		assert!((t.crop.x + 18.0).abs() < 1e-3 && (t.crop.w - 216.0).abs() < 1e-3, "{:?}", t.crop);
		let p = t.params(Vec2::ZERO, 1.0);
		assert_eq!(p.flags, FRACTAL | STITCH | LINEAR | MATRIX | MATRIX_LINEAR);
		assert_eq!(p.freq, Vec2::splat(184.0 / 216.0));
		assert_eq!(p.stitch, Vec2::splat(184.0));
		assert_eq!(p.bias, [0.1, 0.1, 0.14, 0.0]);
		assert_eq!(p.matrix[0], [0.0, 0.0, 0.0, 0.16], "red feeds alpha");
	}

	#[test]
	fn plain_shapes_are_not_the_idiom() {
		assert!(
			detect(
				"<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='5' \
				 height='5'/></svg>"
			)
			.is_none()
		);
	}

	#[test]
	fn scissor_rounds_the_crop_out_and_clips_to_the_target() {
		let t = detect(
			"<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'><filter id='n' \
			 filterUnits='userSpaceOnUse' x='5.3' y='0' width='10' height='40'><feTurbulence \
			 baseFrequency='.1'/></filter><rect width='40' height='40' filter='url(#n)'/></svg>",
		)
		.unwrap();
		// Crop 10.6..30.6 device px at scale 2: texels 10..31, from offset 4.
		assert_eq!(t.scissor(Vec2::new(4.0, 0.0), 2.0, [64, 64]), Some([6, 0, 21, 64]));
		assert_eq!(t.scissor(Vec2::new(20.0, 0.0), 2.0, [8, 8]), Some([0, 0, 8, 8]), "clipped");
		assert_eq!(t.scissor(Vec2::new(31.0, 0.0), 2.0, [8, 8]), None, "past the crop");
	}
}
