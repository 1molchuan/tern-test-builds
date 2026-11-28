//! Text relit to a minimum contrast, and the gradient selection tint.
//!
//! [`correct`] relights a text color that reads too faintly on its
//! background (a past prompt bar's text on its faded block, a theme's chrome
//! tiers): in Oklch it walks the lightness away from the background and
//! stops at the first step that passes the WCAG ratio.
//!
//! [`selection_tint`] samples the theme's two wash colors at a height and
//! relights the blend for the background, so selections carry the wash's
//! gradient down the window.

use stencil_ui::color::{Oklch, Rgb8};

/// Steps of the lightness walk.
const STEPS: u32 = 24;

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

/// `fg` made to read on `bg` with at least `min` WCAG contrast.
///
/// Unchanged when it already does; otherwise lighter on a dark background
/// (darker on a light one) at its own hue and chroma, in the fewest steps
/// that pass; white (black) when no step does.
pub fn correct(fg: Rgb8, bg: Rgb8, min: f64) -> Rgb8 {
	if fg.contrast(bg) >= min {
		return fg;
	}
	let dark = is_dark(bg);
	let Oklch([l, c, h]) = fg.to_oklch();
	for step in 1..=STEPS {
		let t = f64::from(step) / f64::from(STEPS);
		let lightness = if dark {
			(1.0 - l).mul_add(t, l)
		} else {
			l * (1.0 - t)
		};
		let candidate = Rgb8::from_oklch(Oklch([lightness, c, h]));
		if candidate.contrast(bg) >= min {
			return candidate;
		}
	}
	if dark { Rgb8::WHITE } else { Rgb8::BLACK }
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
	const ANSI: [Rgb8; 6] = [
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
			let fixed = correct(fg, PAPER, 4.5);
			assert!(fixed.contrast(PAPER) >= 4.5, "{fg} → {fixed}: {:.2}", fixed.contrast(PAPER));
		}
		// Dark text meant for paper, shown on black, gets lighter.
		let black = Rgb8::from_u32(0x000000);
		let fixed = correct(Rgb8::from_u32(0x303050), black, 4.5);
		assert!(fixed.contrast(black) >= 4.5);
	}

	#[test]
	fn a_passing_pair_is_untouched() {
		for fg in ANSI {
			assert_eq!(correct(fg, PAPER, 3.0), fg);
		}
		assert_eq!(correct(Rgb8::BLACK, PAPER, 4.5), Rgb8::BLACK);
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
