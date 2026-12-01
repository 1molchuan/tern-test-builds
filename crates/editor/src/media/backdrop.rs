//! [`Backdrop`]: what the stage paints under an image's transparent pixels.
//!
//! A transparent image reads against whatever shows through it, and no one
//! backdrop suits them all: light text on clear glass fights a dark
//! checkerboard's squares, a black icon vanishes on it. Composited over
//! black, a pixel's lightness is its premultiplied luma `u`; over white,
//! `1 − (a − u)`. The backdrop over which the image's lightness spreads wider
//! (the larger variance) shows its content in more contrast and replaces the
//! theme's checkerboard; when neither wins by [`SPREAD`] the checkerboard
//! stays. It stays too for an image at least [`OPAQUE`] covered (a photo
//! with a soft hole or clear corners): the backdrop shows only there, where
//! seeing the transparency is the point.
//!
//! The dominant color alone would mislead: a translucent dark panel carrying
//! light text is mostly dark, yet its text reads only over black.

use stencil_color::PremulRgba8;
use stencil_image::Bitmap;

/// How many times the variance of an image's lightness over one solid
/// backdrop must exceed its variance over the other for that one to replace
/// the checkerboard.
const SPREAD: f64 = 1.5;
/// The mean coverage (alpha) from which an image keeps the checkerboard.
const OPAQUE: f64 = 2.0 / 3.0;
/// About how many pixels are measured: larger images are sampled on a grid.
const SAMPLES: u64 = 1 << 20;

/// What the stage paints under an image's transparent pixels (`paint.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backdrop {
	/// Nothing: no pixel is transparent.
	#[default]
	None,
	/// The theme's checkerboard (`--ed-check-a`, `--ed-check-b`): the image
	/// reads alike over dark and light.
	Checker,
	/// Solid `--ed-backdrop-dark`: the image's content is light.
	Dark,
	/// Solid `--ed-backdrop-light`: the image's content is dark.
	Light,
}

impl Backdrop {
	/// The backdrop `bitmap` reads on, its pixels premultiplied by `premul`
	/// (`Rgba8::premultiply` for straight pixels, the identity for
	/// premultiplied ones).
	pub fn of<P: Copy>(bitmap: &Bitmap<P>, premul: impl Fn(P) -> PremulRgba8) -> Self {
		if bitmap.pixels.iter().all(|&px| premul(px).0[3] == u8::MAX) {
			return Self::None;
		}
		let pixels = u64::from(bitmap.width) * u64::from(bitmap.height);
		let step = pixels.div_ceil(SAMPLES).isqrt().max(1) as usize;
		// Σx and Σx² of the lightness over black (`u`) and of the darkness
		// over white (`v`, whose variance is the lightness's there).
		let mut sums = [[0_u64; 2]; 2];
		let mut cover = 0_u64;
		let mut n = 0_u64;
		for row in bitmap
			.pixels
			.chunks_exact(bitmap.width as usize)
			.step_by(step)
		{
			for &px in row.iter().step_by(step) {
				let [r, g, b, a] = premul(px).0;
				// BT.601 luma (`Rgb8::luma`): at most `a`, as no channel exceeds
				// it.
				let u = (77 * u32::from(r) + 150 * u32::from(g) + 29 * u32::from(b)) >> 8;
				for (sum, x) in sums.iter_mut().zip([u, u32::from(a) - u]) {
					sum[0] += u64::from(x);
					sum[1] += u64::from(x * x);
				}
				cover += u64::from(a);
				n += 1;
			}
		}
		let n = n as f64;
		if cover as f64 / n >= OPAQUE * 255.0 {
			return Self::Checker;
		}
		let variance = |[s, s2]: [u64; 2]| {
			let mean = s as f64 / n;
			s2 as f64 / n - mean * mean
		};
		let (dark, light) = (variance(sums[0]), variance(sums[1]));
		if dark > light * SPREAD {
			Self::Dark
		} else if light > dark * SPREAD {
			Self::Light
		} else {
			Self::Checker
		}
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::*;

	/// A 10×10 straight bitmap: `ground` with an `ink` stripe over its top
	/// `rows` rows.
	fn bitmap(ground: Rgba8, ink: Rgba8, rows: usize) -> Bitmap {
		let mut pixels = vec![ground; 100];
		pixels[..rows * 10].fill(ink);
		Bitmap { width: 10, height: 10, pixels }
	}

	fn of(bitmap: &Bitmap) -> Backdrop {
		Backdrop::of(bitmap, Rgba8::premultiply)
	}

	#[test]
	fn ink_on_clear_ground_gets_the_opposite_backdrop() {
		let clear = Rgba8::TRANSPARENT;
		assert_eq!(of(&bitmap(clear, Rgba8::new(240, 240, 240, 255), 2)), Backdrop::Dark);
		assert_eq!(of(&bitmap(clear, Rgba8::new(10, 10, 10, 255), 2)), Backdrop::Light);
	}

	#[test]
	fn light_text_on_a_translucent_dark_panel_reads_over_dark() {
		// Mostly dark by area, as a dominant color would say; its text still
		// needs black under it.
		let panel = Rgba8::new(20, 24, 32, 150);
		assert_eq!(of(&bitmap(panel, Rgba8::new(220, 220, 225, 255), 1)), Backdrop::Dark);
		// Dark text on a translucent light card is the mirror case.
		let card = Rgba8::new(250, 250, 250, 150);
		assert_eq!(of(&bitmap(card, Rgba8::new(30, 30, 30, 255), 1)), Backdrop::Light);
	}

	#[test]
	fn an_image_reading_alike_on_both_keeps_the_checkerboard() {
		let opaque = bitmap(Rgba8::new(90, 90, 90, 255), Rgba8::new(160, 160, 160, 255), 5);
		assert_eq!(of(&opaque), Backdrop::None);
		// One clear corner pixel in a mid-gray picture.
		let mut corner = opaque;
		corner.pixels[0] = Rgba8::TRANSPARENT;
		assert_eq!(of(&corner), Backdrop::Checker);
		// A light picture with a clear band: light over black, yet mostly
		// covered, so its hole shows as one.
		let band = bitmap(Rgba8::new(240, 240, 240, 255), Rgba8::TRANSPARENT, 2);
		assert_eq!(of(&band), Backdrop::Checker);
		// Nothing drawn at all.
		assert_eq!(of(&bitmap(Rgba8::TRANSPARENT, Rgba8::TRANSPARENT, 0)), Backdrop::Checker);
	}
}
