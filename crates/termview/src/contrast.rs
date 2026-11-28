//! Automatic contrast correction and the gradient selection tint.
//!
//! [`correct`] relights a text color that reads too faintly on its
//! background (a TUI designed for dark backgrounds on a light theme): in
//! Oklch it walks the lightness away from the background while turning the
//! hue towards the nearest of the theme's own colors, and stops at the
//! first step that passes the WCAG ratio. [`Corrector`] caches the answer
//! per (text, background) pair for one set of theme colors, so a frame
//! pays a hash lookup per run.
//!
//! [`selection_tint`] samples the theme's two wash colors at a height and
//! relights the blend for the background, so selections carry the wash's
//! gradient down the window.

use stencil_hash::HashMap;
use stencil_ui::color::{Oklch, Rgb8};

/// Steps of the lightness walk.
const STEPS: u32 = 24;
/// Chroma below which a color counts as gray (no hue to turn).
const GRAY: f64 = 0.03;

/// Whether `bg` is dark: text on it contrasts more with white than black.
fn is_dark(bg: Rgb8) -> bool {
	// Where the contrast to black equals the contrast to white.
	bg.relative_luminance() < 0.179
}

/// Hue `from` turned towards `to` by `t` (0–1) along the shorter arc.
fn toward(from: f64, to: f64, t: f64) -> f64 {
	let d = (to - from + 540.0).rem_euclid(360.0) - 180.0;
	d.mul_add(t, from).rem_euclid(360.0)
}

/// The chromatic color of `anchors` nearest `color` in Oklch (lightness,
/// chroma and hue together), if any.
fn nearest(color: Oklch, anchors: &[Rgb8]) -> Option<Oklch> {
	let Oklch([l, c, h]) = color;
	anchors
		.iter()
		.map(|a| a.to_oklch())
		.filter(|a| a.0[1] >= GRAY)
		.map(|a| {
			let Oklch([al, ac, ah]) = a;
			let dh = ((ah - h + 540.0).rem_euclid(360.0) - 180.0).to_radians();
			// Oklab distance, with the hue difference as an arc on the mean
			// chroma.
			let arc = c.midpoint(ac) * dh;
			((al - l).powi(2) + (ac - c).powi(2) + arc.powi(2), a)
		})
		.min_by(|x, y| x.0.total_cmp(&y.0))
		.map(|(_, a)| a)
}

/// `fg` made to read on `bg` with at least `min` WCAG contrast.
///
/// Unchanged when it already does; otherwise lighter on a dark background
/// (darker on a light one), its hue turned towards the nearest chromatic
/// color of `anchors` (the theme's ANSI colors), in the fewest steps
/// that pass.
pub fn correct(fg: Rgb8, bg: Rgb8, anchors: &[Rgb8], min: f64) -> Rgb8 {
	if fg.contrast(bg) >= min {
		return fg;
	}
	let dark = is_dark(bg);
	let start = fg.to_oklch();
	let Oklch([l, c, h]) = start;
	let target = (c >= GRAY)
		.then(|| nearest(start, anchors))
		.flatten()
		.map(|a| a.0[2]);
	for step in 1..=STEPS {
		let t = f64::from(step) / f64::from(STEPS);
		let lightness = if dark {
			(1.0 - l).mul_add(t, l)
		} else {
			l * (1.0 - t)
		};
		// The hue settles on the anchor's in the first half of the walk.
		let hue = target.map_or(h, |th| toward(h, th, (2.0 * t).min(1.0)));
		let candidate = Rgb8::from_oklch(Oklch([lightness, c, hue]));
		if candidate.contrast(bg) >= min {
			return candidate;
		}
	}
	if dark { Rgb8::WHITE } else { Rgb8::BLACK }
}

/// Cached [`correct`] answers for one theme: cleared when the minimum,
/// the background or the anchors change.
#[derive(Default)]
pub struct Corrector {
	/// The minimum ratio, the grid background and the anchors the cache
	/// holds answers for.
	key:  Option<(u64, Rgb8, Vec<Rgb8>)>,
	/// (text, background) → corrected text.
	memo: HashMap<(Rgb8, Rgb8), Rgb8>,
}

impl Corrector {
	/// Keeps the cache when `min`, `bg` and `anchors` are the ones it was
	/// filled for, else empties it.
	pub fn prepare(&mut self, min: f64, bg: Rgb8, anchors: &[Rgb8]) {
		let same = self
			.key
			.as_ref()
			.is_some_and(|(m, b, a)| *m == min.to_bits() && *b == bg && a == anchors);
		if !same {
			self.key = Some((min.to_bits(), bg, anchors.to_vec()));
			self.memo.clear();
		}
	}

	/// [`correct`] of `fg` on `bg`, from the cache when seen before.
	pub fn get(&mut self, fg: Rgb8, bg: Rgb8) -> Rgb8 {
		let Some((min, _, anchors)) = &self.key else {
			return fg;
		};
		let (min, anchors) = (f64::from_bits(*min), anchors.as_slice());
		*self
			.memo
			.entry((fg, bg))
			.or_insert_with(|| correct(fg, bg, anchors, min))
	}
}

/// The selection color at height `t` (0 top – 1 bottom of the window).
///
/// The blend of the wash colors `a` → `b`, relit for `bg` (a dim, calm
/// tone on dark backgrounds, a pale one on light) so text keeps reading
/// over it.
pub fn selection_tint(a: Rgb8, b: Rgb8, t: f64, bg: Rgb8) -> Rgb8 {
	let (Oklch([_, ca, ha]), Oklch([_, cb, hb])) = (a.to_oklch(), b.to_oklch());
	let t = t.clamp(0.0, 1.0);
	let hue = toward(ha, hb, t);
	// Pastel on paper, deep on black: both well inside sRGB, so the hue
	// survives gamut mapping. On paper the tint is a clear step off the page
	// (macOS's selection reads at a glance), and a grayish wash still gets
	// enough color to read as a selection, not a gray band.
	let (lightness, cap, floor): (f64, f64, f64) = if is_dark(bg) {
		(0.4, 0.1, 0.0)
	} else {
		(0.83, 0.11, 0.045)
	};
	let chroma = (cb - ca).mul_add(t, ca).clamp(floor, cap.max(floor));
	Rgb8::from_oklch(Oklch([lightness, chroma, hue]))
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A light theme's ANSI colors (red, green, yellow, blue, magenta, cyan).
	const ANCHORS: [Rgb8; 6] = [
		Rgb8::from_u32(0xcf3a3f),
		Rgb8::from_u32(0x1d8a5a),
		Rgb8::from_u32(0xa86a00),
		Rgb8::from_u32(0x2f5fe0),
		Rgb8::from_u32(0x8a4fd8),
		Rgb8::from_u32(0x0f7f93),
	];
	const PAPER: Rgb8 = Rgb8::from_u32(0xfbfbfa);

	/// Degrees between two hues.
	fn hue_gap(a: f64, b: f64) -> f64 {
		((a - b + 540.0).rem_euclid(360.0) - 180.0).abs()
	}

	#[test]
	fn a_failing_pair_is_corrected_to_the_minimum() {
		// btop's pale yellow and lsd's light cyan, made for black.
		for fg in [Rgb8::from_u32(0xffff87), Rgb8::from_u32(0x87d7ff), Rgb8::from_u32(0xdddddd)] {
			assert!(fg.contrast(PAPER) < 4.5);
			let fixed = correct(fg, PAPER, &ANCHORS, 4.5);
			assert!(fixed.contrast(PAPER) >= 4.5, "{fg} → {fixed}: {:.2}", fixed.contrast(PAPER));
		}
		// Dark text meant for paper, shown on black, gets lighter.
		let black = Rgb8::from_u32(0x000000);
		let fixed = correct(Rgb8::from_u32(0x303050), black, &ANCHORS, 4.5);
		assert!(fixed.contrast(black) >= 4.5);
	}

	#[test]
	fn a_passing_pair_is_untouched() {
		for fg in ANCHORS {
			assert_eq!(correct(fg, PAPER, &ANCHORS, 3.0), fg);
		}
		assert_eq!(correct(Rgb8::BLACK, PAPER, &ANCHORS, 4.5), Rgb8::BLACK);
	}

	#[test]
	fn the_corrected_hue_lands_near_a_theme_color() {
		// A washed-out teal ends on the theme's cyan family.
		let fg = Rgb8::from_u32(0x8fe3d4);
		let fixed = correct(fg, PAPER, &ANCHORS, 4.5).to_oklch().0[2];
		let nearest = ANCHORS
			.iter()
			.map(|a| hue_gap(a.to_oklch().0[2], fixed))
			.fold(f64::MAX, f64::min);
		assert!(nearest < 15.0, "hue {fixed:.0} is {nearest:.0}° from every theme color");
		// Grays stay gray.
		let gray = correct(Rgb8::from_u32(0xcccccc), PAPER, &ANCHORS, 4.5).to_oklch();
		assert!(gray.0[1] < GRAY);
	}

	#[test]
	fn the_cache_answers_again_and_resets_with_the_theme() {
		let mut c = Corrector::default();
		assert_eq!(c.get(Rgb8::WHITE, PAPER), Rgb8::WHITE, "unprepared: untouched");
		c.prepare(4.5, PAPER, &ANCHORS);
		let first = c.get(Rgb8::from_u32(0xffff87), PAPER);
		assert_eq!(c.get(Rgb8::from_u32(0xffff87), PAPER), first);
		c.prepare(1.0, PAPER, &ANCHORS);
		assert_eq!(c.get(Rgb8::from_u32(0xffff87), PAPER), Rgb8::from_u32(0xffff87));
	}

	#[test]
	fn selection_tint_follows_the_wash_and_the_background() {
		let (a, b) = (Rgb8::from_u32(0x44cfff), Rgb8::from_u32(0xb35cff));
		let top = selection_tint(a, b, 0.0, PAPER);
		let bottom = selection_tint(a, b, 1.0, PAPER);
		assert!(hue_gap(top.to_oklch().0[2], a.to_oklch().0[2]) < 15.0);
		assert!(hue_gap(bottom.to_oklch().0[2], b.to_oklch().0[2]) < 15.0);
		// Pale on paper, dim on black: dark text reads on one, light on the
		// other.
		assert!(Rgb8::from_u32(0x1f2126).contrast(top) >= 7.0);
		let night = selection_tint(a, b, 0.5, Rgb8::BLACK);
		assert!(Rgb8::from_u32(0xdddddd).contrast(night) >= 4.5);
	}
}
