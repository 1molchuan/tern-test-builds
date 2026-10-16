//! Chrome-faithful rasterization of the SVG noise idiom
//! `<rect filter="url(#n)"/>` with `<filter><feTurbulence/>[<feColorMatrix/>]`
//! (the page's canvas grain).
//!
//! resvg stitches per device-pixel tile and samples at pixel corners; Chrome
//! (Skia) implements the spec reference code with the stitch tile equal to
//! the filter region in user units, samples at `(device_px + 0.5) / dpr +
//! 0.5` user units (pixel centers plus Skia's one-pixel translate), stores
//! every primitive result as 8-bit premultiplied color in the primitive's
//! `color-interpolation-filters` space and converts the result to sRGB.

use stencil_color::{LinearSrgb, PremulRgba, PremulRgba8, Rgba, Rgba8, Srgb};
use usvg::filter::{ColorInterpolation, ColorMatrixKind, Input, Kind, TurbulenceKind};

use crate::{ImageData, ImageFormat};

const RAND_M: i32 = 2_147_483_647;
const RAND_A: i32 = 16807;
const RAND_Q: i32 = 127_773;
const RAND_R: i32 = 2836;
const B_SIZE: usize = 0x100;
const B_LEN: usize = B_SIZE + B_SIZE + 2;
const BM: i32 = 0xff;
const PERLIN_N: i32 = 0x1000;

/// The noise filter this module renders.
struct Noise {
	/// Filter region in user units (also the stitch tile).
	region:  [f64; 4],
	/// Base frequency.
	freq:    [f64; 2],
	/// Octaves.
	octaves: u32,
	/// Seed.
	seed:    i32,
	/// `stitchTiles="stitch"`.
	stitch:  bool,
	/// `fractalNoise` (else `turbulence`).
	fractal: bool,
	/// Turbulence color space is linearRGB.
	linear:  bool,
	/// Optional color matrix (row-major 4×5) and whether it runs in linearRGB.
	matrix:  Option<([f32; 20], bool)>,
}

/// Whether a tree uses the recognized page-noise idiom.
pub(super) fn supports(tree: &usvg::Tree) -> bool {
	detect(tree).is_some()
}

/// Rasterizes `tree` at `scale` device px per user unit when it is exactly
/// the noise idiom; `None` otherwise (the caller falls back to resvg).
#[cfg(test)]
pub(super) fn rasterize(tree: &usvg::Tree, scale: f32) -> Option<ImageData> {
	let size = tree.size();
	let pw = (size.width() * scale).ceil().max(1.0) as u32;
	let ph = (size.height() * scale).ceil().max(1.0) as u32;
	rasterize_region(tree, scale, [0.0; 2], [pw, ph])
}

/// Samples only the requested output rectangle. Turbulence has no image-input
/// dependencies, and its stitch period remains the original filter region.
pub(super) fn rasterize_region(
	tree: &usvg::Tree,
	scale: f32,
	origin: [f32; 2],
	size: [u32; 2],
) -> Option<ImageData> {
	let noise = detect(tree)?;
	let [pw, ph] = size;
	let lattice = Lattice::new(noise.seed);
	let stitch = noise.stitch.then(|| stitch_setup(&noise));
	let freq = stitch.map_or(noise.freq, |s| s.freq);
	let dpr = f64::from(scale);
	let mut pixels = Vec::with_capacity((pw as usize).checked_mul(ph as usize)?);
	for py in 0..ph {
		let uy = f64::from(origin[1]) + (f64::from(py) + 0.5) / dpr + 0.5;
		for px in 0..pw {
			let ux = f64::from(origin[0]) + (f64::from(px) + 0.5) / dpr + 0.5;
			let inside = ux >= noise.region[0]
				&& uy >= noise.region[1]
				&& ux < noise.region[0] + noise.region[2]
				&& uy < noise.region[1] + noise.region[3];
			if !inside {
				pixels.push(PremulRgba8::default());
				continue;
			}
			let mut c = Rgba8::TRANSPARENT;
			let sums = lattice.turbulence(ux, uy, freq, noise.octaves, noise.fractal, stitch);
			for (out, n) in c.0.iter_mut().zip(sums) {
				let v = if noise.fractal {
					f64::midpoint(n * 255.0, 255.0)
				} else {
					n * 255.0
				};
				*out = (v.clamp(0.0, 255.0) + 0.5) as u8;
			}
			pixels.push(shade(&noise, c.premultiply()));
		}
	}
	let bytes = bytemuck::cast_vec(pixels);
	Some(ImageData { width: pw, height: ph, format: ImageFormat::Rgba8Premul, bytes })
}

/// Finds the idiom: one filtered group (identity transform) holding the only
/// content, whose filter is `feTurbulence` optionally followed by an
/// `feColorMatrix` on its result.
fn detect(tree: &usvg::Tree) -> Option<Noise> {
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
	let matrix = match rest {
		[] => None,
		[p] => {
			let Kind::ColorMatrix(m) = p.kind() else {
				return None;
			};
			if !matches!(m.input(), Input::Reference(r) if r == first.result()) {
				return None;
			}
			Some((color_matrix(m.kind())?, p.color_interpolation() == ColorInterpolation::LinearRGB))
		},
		_ => return None,
	};
	let r = filter.rect();
	Some(Noise {
		region: [f64::from(r.x()), f64::from(r.y()), f64::from(r.width()), f64::from(r.height())],
		freq: [f64::from(t.base_frequency_x().get()), f64::from(t.base_frequency_y().get())],
		octaves: t.num_octaves(),
		seed: t.seed(),
		stitch: t.stitch_tiles(),
		fractal: t.kind() == TurbulenceKind::FractalNoise,
		linear: first.color_interpolation() == ColorInterpolation::LinearRGB,
		matrix,
	})
}

/// A color matrix kind as row-major 4×5 values.
fn color_matrix(kind: &ColorMatrixKind) -> Option<[f32; 20]> {
	match kind {
		ColorMatrixKind::Matrix(v) => v.as_slice().try_into().ok(),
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

/// A stored primitive result as straight float color. Its channels are in
/// the primitive's `color-interpolation-filters` space (linearRGB channels
/// ride in [`Rgba`] like sRGB ones; [`convert`] switches spaces).
fn load(px: PremulRgba8) -> Rgba {
	PremulRgba::from(px).unpremultiply()
}

/// Straight float color to 8-bit premultiplied storage.
fn store(c: Rgba) -> PremulRgba8 {
	c.clamp().premultiply().to_premul_rgba8()
}

/// Converts straight color channels between sRGB and linearRGB (clamped to
/// `0..=1` first).
fn convert(c: Rgba, from_linear: bool, to_linear_space: bool) -> Rgba {
	let clamped = c.clamp();
	match (from_linear, to_linear_space) {
		(true, false) => Rgba::from_srgb(Srgb::from(LinearSrgb(clamped.srgb().0)), c.a()),
		(false, true) => Rgba::from_srgb(Srgb(LinearSrgb::from(clamped.srgb()).0), c.a()),
		_ => c,
	}
}

/// Runs the color matrix (if any) on the turbulence result and converts the
/// final result to sRGB, with 8-bit premultiplied storage between steps.
fn shade(noise: &Noise, turb: PremulRgba8) -> PremulRgba8 {
	let mut space = noise.linear;
	let mut px = turb;
	if let Some((m, linear)) = noise.matrix {
		let c = convert(load(px), space, linear).0;
		let mut out = [0.0f32; 4];
		for (row, o) in out.iter_mut().enumerate() {
			let k = &m[row * 5..row * 5 + 5];
			*o = k[0] * c[0] + k[1] * c[1] + k[2] * c[2] + k[3] * c[3] + k[4];
		}
		px = store(Rgba(out));
		space = linear;
	}
	if space {
		px = store(convert(load(px), true, false));
	}
	px
}

/// Stitching state for one octave.
#[derive(Clone, Copy, Debug)]
struct Stitch {
	/// Adjusted base frequency.
	freq:   [f64; 2],
	/// Lattice width / height to subtract when wrapping.
	width:  i32,
	/// Lattice height.
	height: i32,
	/// Wrap threshold x.
	wrap_x: i32,
	/// Wrap threshold y.
	wrap_y: i32,
}

/// Frequency adjustment and initial stitch values for the filter-region tile.
fn stitch_setup(noise: &Noise) -> Stitch {
	let [tx, ty, tw, th] = noise.region;
	let adjust = |f: f64, len: f64| {
		if f == 0.0 {
			return f;
		}
		let lo = (len * f).floor() / len;
		let hi = (len * f).ceil() / len;
		if f / lo < hi / f { lo } else { hi }
	};
	let freq = [adjust(noise.freq[0], tw), adjust(noise.freq[1], th)];
	let width = (tw * freq[0] + 0.5) as i32;
	let height = (th * freq[1] + 0.5) as i32;
	Stitch {
		freq,
		width,
		height,
		wrap_x: (tx * freq[0] + f64::from(PERLIN_N) + f64::from(width)) as i32,
		wrap_y: (ty * freq[1] + f64::from(PERLIN_N) + f64::from(height)) as i32,
	}
}

/// The spec's lattice and gradient tables for a seed.
struct Lattice {
	selector: [usize; B_LEN],
	gradient: Vec<[[f64; 2]; B_LEN]>,
}

/// The spec's Park–Miller step.
const fn random(seed: i32) -> i32 {
	let r = RAND_A * (seed % RAND_Q) - RAND_R * (seed / RAND_Q);
	if r <= 0 { r + RAND_M } else { r }
}

/// Hermite smoothing.
fn s_curve(t: f64) -> f64 {
	t * t * (3.0 - 2.0 * t)
}

/// Linear interpolation.
fn lerp(t: f64, a: f64, b: f64) -> f64 {
	a + t * (b - a)
}

impl Lattice {
	fn new(mut seed: i32) -> Self {
		let mut selector = [0usize; B_LEN];
		let mut gradient = vec![[[0.0f64; 2]; B_LEN]; 4];
		if seed <= 0 {
			seed = -(seed % (RAND_M - 1)) + 1;
		}
		if seed > RAND_M - 1 {
			seed = RAND_M - 1;
		}
		for g in &mut gradient {
			for (i, v) in g.iter_mut().take(B_SIZE).enumerate() {
				selector[i] = i;
				for c in v.iter_mut() {
					seed = random(seed);
					*c = f64::from((seed % (2 * B_SIZE as i32)) - B_SIZE as i32) / B_SIZE as f64;
				}
				let s = v[0].hypot(v[1]);
				v[0] /= s;
				v[1] /= s;
			}
		}
		for i in (1..B_SIZE).rev() {
			let k = selector[i];
			seed = random(seed);
			let j = (seed % B_SIZE as i32) as usize;
			selector[i] = selector[j];
			selector[j] = k;
		}
		for i in 0..B_SIZE + 2 {
			selector[B_SIZE + i] = selector[i];
			for g in &mut gradient {
				g[B_SIZE + i] = g[i];
			}
		}
		Self { selector, gradient }
	}

	/// Summed noise of `octaves` for every channel at user point `(x, y)`.
	fn turbulence(
		&self,
		x: f64,
		y: f64,
		freq: [f64; 2],
		octaves: u32,
		fractal: bool,
		mut stitch: Option<Stitch>,
	) -> [f64; 4] {
		let (mut x, mut y) = (x * freq[0], y * freq[1]);
		let mut sums = [0.0; 4];
		let mut ratio = 1.0;
		for _ in 0..octaves {
			let octave = self.noise2(x, y, stitch);
			for (sum, n) in sums.iter_mut().zip(octave) {
				*sum += if fractal { n } else { n.abs() } / ratio;
			}
			x *= 2.0;
			y *= 2.0;
			ratio *= 2.0;
			if let Some(s) = &mut stitch {
				s.width *= 2;
				s.wrap_x = 2 * s.wrap_x - PERLIN_N;
				s.height *= 2;
				s.wrap_y = 2 * s.wrap_y - PERLIN_N;
			}
		}
		sums
	}

	/// One octave of gradient noise for every channel: the channels share
	/// the lattice cell and its smoothing, only their gradients differ.
	fn noise2(&self, x: f64, y: f64, stitch: Option<Stitch>) -> [f64; 4] {
		let t = x + f64::from(PERLIN_N);
		let mut bx0 = t as i32;
		let mut bx1 = bx0 + 1;
		let rx0 = t - f64::from(t as i32);
		let rx1 = rx0 - 1.0;
		let t = y + f64::from(PERLIN_N);
		let mut by0 = t as i32;
		let mut by1 = by0 + 1;
		let ry0 = t - f64::from(t as i32);
		let ry1 = ry0 - 1.0;
		if let Some(s) = stitch {
			if bx0 >= s.wrap_x {
				bx0 -= s.width;
			}
			if bx1 >= s.wrap_x {
				bx1 -= s.width;
			}
			if by0 >= s.wrap_y {
				by0 -= s.height;
			}
			if by1 >= s.wrap_y {
				by1 -= s.height;
			}
		}
		let (bx0, bx1, by0, by1) =
			((bx0 & BM) as usize, (bx1 & BM) as usize, (by0 & BM) as usize, (by1 & BM) as usize);
		let i = self.selector[bx0];
		let j = self.selector[bx1];
		let b00 = self.selector[i + by0];
		let b10 = self.selector[j + by0];
		let b01 = self.selector[i + by1];
		let b11 = self.selector[j + by1];
		let sx = s_curve(rx0);
		let sy = s_curve(ry0);
		std::array::from_fn(|ch| {
			let g = &self.gradient[ch];
			let a = lerp(sx, rx0 * g[b00][0] + ry0 * g[b00][1], rx1 * g[b10][0] + ry0 * g[b10][1]);
			let b = lerp(sx, rx0 * g[b01][0] + ry1 * g[b01][1], rx1 * g[b11][0] + ry1 * g[b11][1]);
			lerp(sy, a, b)
		})
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const NOISE: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='180' height='180'><filter \
	                     id='n'><feTurbulence type='fractalNoise' baseFrequency='.85' \
	                     numOctaves='2' stitchTiles='stitch'/><feColorMatrix values='1 0 0 0 0  0 \
	                     1 0 0 0  0 0 1 0 0  0 0 0 0 1'/></filter><rect width='100%' height='100%' \
	                     filter='url(#n)'/></svg>";

	fn tree(src: &str) -> usvg::Tree {
		usvg::Tree::from_str(src, &usvg::Options::default()).unwrap()
	}

	#[test]
	fn detects_the_idiom_with_the_default_filter_region() {
		let noise = detect(&tree(NOISE)).unwrap();
		for (got, want) in noise.region.iter().zip([-18.0, -18.0, 216.0, 216.0]) {
			assert!((got - want).abs() < 1e-3, "{:?}", noise.region);
		}
		assert!(noise.fractal && noise.stitch && noise.linear && noise.octaves == 2);
		let s = stitch_setup(&noise);
		assert!((s.freq[0] - 184.0 / 216.0).abs() < 1e-6 && s.width == 184);
	}

	#[test]
	#[ignore]
	fn zz_dump_cpu() {
		for name in ["opaque", "grain", "turb"] {
			let src = std::fs::read_to_string(format!("/tmp/noise-ref/{name}.svg")).unwrap();
			for dpr in [1.0f32, 2.0] {
				let img = rasterize(&tree(&src), dpr).unwrap();
				std::fs::write(format!("/tmp/noise-ref/cpu_{name}_{dpr}.rgba"), &img.bytes).unwrap();
			}
		}
	}

	#[test]
	fn plain_shapes_are_not_the_idiom() {
		let t = tree(
			"<svg xmlns='http://www.w3.org/2000/svg' width='10' height='10'><rect width='5' \
			 height='5'/></svg>",
		);
		assert!(detect(&t).is_none());
	}

	/// Chrome captures of the same SVG at DPR 1 and 2 (`/tmp/sweep`, when
	/// present on the machine that produced them).
	#[test]
	fn matches_chrome_captures() {
		for (dpr, file) in
			[(1.0, "/tmp/sweep/noise_chrome_1.png"), (2.0, "/tmp/sweep/noise_chrome.png")]
		{
			let Ok(data) = std::fs::read(file) else {
				return;
			};
			let Ok(reference) = tiny_skia::Pixmap::decode_png(&data) else {
				return;
			};
			let ours = rasterize(&tree(NOISE), dpr).unwrap();
			let mut err = 0u64;
			let mut n = 0u64;
			for y in 0..ours.height.min(reference.height()) {
				for x in 0..ours.width.min(reference.width()) {
					let r = reference.pixel(x, y).unwrap();
					let o = bytemuck::cast_slice::<u8, PremulRgba8>(&ours.bytes)
						[(y * ours.width + x) as usize]
						.0;
					for (a, b) in [r.red(), r.green(), r.blue()].iter().zip(&o) {
						err += u64::from(a.abs_diff(*b));
						n += 1;
					}
				}
			}
			let mean = err as f64 / n as f64;
			assert!(mean < 1.5, "DPR {dpr}: mean |Δ| {mean}");
		}
	}
}
