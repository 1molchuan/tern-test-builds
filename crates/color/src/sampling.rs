//! Sampling policies and filtering of byte-encoded premultiplied pixels.

/// How a drawn image is reconstructed from its texels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sampling {
	/// Bilinear interpolation of the original pixels.
	#[default]
	Linear,
	/// Exact texel fetches with no interpolation or mip selection.
	Nearest,
	/// Bilinear magnification, and minification from the finest mip level
	/// that is not magnified (`sample_image` in gfx's `common.wgsl`).
	HighQuality,
}

/// Number of levels (including the original) in a GPU-compatible mip chain.
pub const fn mip_count([width, height]: [u32; 2]) -> u32 {
	let max = if width > height { width } else { height };
	max.bit_width()
}

/// The next GPU-compatible mip: floor-halved dimensions with at least one
/// texel per axis. The filter covers the entire image even at odd sizes.
pub fn next_mip<const N: usize>(
	src: &[[u8; N]],
	[w, h]: [u32; 2],
) -> Option<([u32; 2], Vec<[u8; N]>)> {
	if w == 0 || h == 0 || (w == 1 && h == 1) {
		return None;
	}
	let (dw, dh) = ((w / 2).max(1), (h / 2).max(1));
	let mut dst = Vec::with_capacity(dw as usize * dh as usize);
	if w.is_multiple_of(2) && h.is_multiple_of(2) {
		let w = w as usize;
		for rows in src.chunks_exact(w * 2) {
			let (top, bottom) = rows.split_at(w);
			for (top, bottom) in top.as_chunks::<2>().0.iter().zip(bottom.as_chunks::<2>().0) {
				dst.push(std::array::from_fn(|c| {
					((u16::from(top[0][c])
						+ u16::from(top[1][c])
						+ u16::from(bottom[0][c])
						+ u16::from(bottom[1][c])
						+ 2)
						/ 4) as u8
				}));
			}
		}
	} else {
		let xs = taps(w, dw);
		for y in taps(h, dh) {
			for x in &xs {
				let mut sum = [0; N];
				for (j, wy) in y.weights.into_iter().enumerate().filter(|&(_, w)| w != 0) {
					let row = (y.first + j) * w as usize + x.first;
					for (i, wx) in x.weights.into_iter().enumerate().filter(|&(_, w)| w != 0) {
						for (sum, byte) in sum.iter_mut().zip(src[row + i]) {
							*sum += wx * wy * u32::from(byte);
						}
					}
				}
				dst.push(sum.map(|value| ((value + 32768) >> 16) as u8));
			}
		}
	}
	Some(([dw, dh], dst))
}

/// One output pixel's footprint along an axis: the first source pixel and
/// the weights (summing to 256) of it and the next two.
#[derive(Clone, Copy)]
pub struct Taps {
	/// First source pixel of the footprint.
	pub first:   usize,
	/// Fixed-point weights for the first pixel and its two successors.
	pub weights: [u32; 3],
}

/// The footprints of `dst` output pixels over `src` source pixels
/// (floor- or ceil-halved): exact overlaps, rounded to 1/256 with the
/// rounding error folded into the largest weight.
pub fn taps(src: u32, dst: u32) -> Vec<Taps> {
	let (src, dst) = (u64::from(src), u64::from(dst));
	(0..dst)
		.map(|i| {
			// Output pixel `i` covers source `[i·src, (i+1)·src)` in units of
			// 1/dst source pixels; source pixel `j` is `[j·dst, (j+1)·dst)`.
			let (lo, hi) = (i * src, (i + 1) * src);
			let first = lo / dst;
			let mut weights = [0u32; 3];
			for (k, weight) in weights.iter_mut().enumerate() {
				let j = first + k as u64;
				let overlap = hi.min((j + 1) * dst).saturating_sub(lo.max(j * dst));
				*weight = u32::try_from((overlap * 256 + src / 2) / src).unwrap_or(256);
			}
			let sum: u32 = weights.iter().sum();
			let largest = (0..3).max_by_key(|&k| weights[k]).unwrap_or(0);
			weights[largest] = (weights[largest] + 256).saturating_sub(sum);
			Taps { first: first as usize, weights }
		})
		.collect()
}
