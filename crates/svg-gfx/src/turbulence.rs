//! The SVG noise idiom `<rect filter="url(#n)"/>` with
//! `<filter><feTurbulence/>[<feColorMatrix/>]</filter>` (the page's canvas
//! grain), drawn on the GPU the way Chrome draws it.
//!
//! Blink hands `feTurbulence` to Skia's Perlin noise shader and turns the
//! color matrix and every `color-interpolation-filters` change into color
//! filters. Skia evaluates the noise in user units at `(device px + 0.5) /
//! scale + 0.5`, stores it as 8-bit premultiplied color, crops it to the
//! primitive subregion, and folds the color filters into that draw.

use stencil_gfx::{TurbulenceColorMatrix, TurbulenceDesc};
use stencil_math::{Affine2, Vec2};
use stencil_svg::{
	BlendMode, ColorInterpolation, ColorMatrixKind, FilterInput, FilterKind, Group, Node, Tree,
	TurbulenceKind,
};

// One filtered group must be the only content, with an identity transform and
// a filter whose turbulence optionally feeds a color matrix over the same
// region.
pub fn detect(tree: &Tree) -> Option<TurbulenceDesc> {
	let mut group = &tree.root;
	while group.filters.is_empty() {
		let [Node::Group(child)] = group.children.as_slice() else {
			return None;
		};
		if !plain(group) {
			return None;
		}
		group = child;
	}
	let [filter] = group.filters.as_slice() else {
		return None;
	};
	if group.abs_transform != Affine2::IDENTITY || !plain(group) {
		return None;
	}
	let (first, rest) = filter.primitives.split_first()?;
	let FilterKind::Turbulence {
		base_frequency_x,
		base_frequency_y,
		num_octaves,
		seed,
		stitch_tiles,
		kind,
	} = &first.kind
	else {
		return None;
	};
	let color_matrix = match rest {
		[] => None,
		[p] => {
			let FilterKind::ColorMatrix { input, kind } = &p.kind else {
				return None;
			};
			if !matches!(input, FilterInput::Reference(r) if r.is_empty() || r == &first.result)
				|| p.rect != first.rect
			{
				return None;
			}
			let values = color_matrix(kind)?;
			let (mut matrix, mut bias) = ([[0.0; 4]; 4], [0.0; 4]);
			for (row, k) in values.as_chunks::<5>().0.iter().enumerate() {
				for (column, &v) in matrix.iter_mut().zip(k) {
					column[row] = v;
				}
				bias[row] = k[4];
			}
			Some(TurbulenceColorMatrix {
				matrix,
				bias,
				linear: p.color_interpolation == ColorInterpolation::LinearRGB,
			})
		},
		_ => return None,
	};
	let region = first.rect;
	let crop = region.intersect(&filter.rect);
	if crop.is_empty() {
		return None;
	}
	// Blink's stitch tile: the subregion's size, truncated to whole units.
	let tile = [region.w as u32, region.h as u32];
	Some(TurbulenceDesc {
		crop,
		frequency: Vec2::new(*base_frequency_x, *base_frequency_y),
		octaves: *num_octaves,
		seed: *seed,
		stitch_tile: (*stitch_tiles && tile[0] > 0 && tile[1] > 0).then_some(tile),
		fractal: *kind == TurbulenceKind::FractalNoise,
		linear: first.color_interpolation == ColorInterpolation::LinearRGB,
		color_matrix,
	})
}

fn plain(group: &Group) -> bool {
	group.opacity == 1.0
		&& group.blend_mode == BlendMode::Normal
		&& group.clip_path.is_none()
		&& group.mask.is_none()
}

/// A color matrix kind as row-major 4×5 values, as Blink builds them.
fn color_matrix(kind: &ColorMatrixKind) -> Option<[f32; 20]> {
	match kind {
		ColorMatrixKind::Matrix(v) => Some(*v),
		ColorMatrixKind::Saturate(s) => {
			let s = *s;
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

#[cfg(test)]
mod tests {
	use stencil_gfx::Turbulence;
	use stencil_svg::Options;

	use super::*;

	fn descriptor(src: &str) -> Option<TurbulenceDesc> {
		detect(&Tree::from_str(src, &Options::default()).unwrap())
	}

	#[test]
	fn stitches_over_the_default_filter_region() {
		let desc = descriptor(
			"<svg xmlns='http://www.w3.org/2000/svg' width='180' height='180'><filter \
			 id='n'><feTurbulence type='fractalNoise' baseFrequency='.85' numOctaves='2' \
			 stitchTiles='stitch'/><feColorMatrix values='0 0 0 0 .1  0 0 0 0 .1  0 0 0 0 .14  .16 0 \
			 0 0 0'/></filter><rect width='100%' height='100%' filter='url(#n)'/></svg>",
		)
		.unwrap();
		let matrix = desc.color_matrix.as_ref().unwrap();
		assert!(desc.fractal && desc.stitch_tile.is_some() && desc.linear && matrix.linear);
		assert_eq!(matrix.bias, [0.1, 0.1, 0.14, 0.0]);
		assert_eq!(matrix.matrix[0], [0.0, 0.0, 0.0, 0.16], "red feeds alpha");
		let t = Turbulence::new(desc);
		let crop = t.crop();
		assert!((crop.x + 18.0).abs() < 1e-3 && (crop.w - 216.0).abs() < 1e-3, "{crop:?}");
		assert_eq!(t.frequency(), Vec2::splat(184.0 / 216.0));
		assert_eq!(t.stitch(), Vec2::splat(184.0));
	}

	#[test]
	fn plain_shapes_are_not_the_idiom() {
		assert!(
			descriptor(
				"<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='5' \
				 height='5'/></svg>"
			)
			.is_none()
		);
	}

	#[test]
	fn scissor_rounds_the_crop_out_and_clips_to_the_target() {
		let desc = descriptor(
			"<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'><filter id='n' \
			 filterUnits='userSpaceOnUse' x='5.3' y='0' width='10' height='40'><feTurbulence \
			 baseFrequency='.1'/></filter><rect width='40' height='40' filter='url(#n)'/></svg>",
		)
		.unwrap();
		let t = Turbulence::new(desc);
		// Crop 10.6..30.6 device px at scale 2: texels 10..31, from offset 4.
		assert_eq!(t.scissor(Vec2::new(4.0, 0.0), 2.0, [64, 64]), Some([6, 0, 21, 64]));
		assert_eq!(t.scissor(Vec2::new(20.0, 0.0), 2.0, [8, 8]), Some([0, 0, 8, 8]), "clipped");
		assert_eq!(t.scissor(Vec2::new(31.0, 0.0), 2.0, [8, 8]), None, "past the crop");
	}
}
