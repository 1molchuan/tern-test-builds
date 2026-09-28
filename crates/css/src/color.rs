//! Color spaces, conversions and `color-mix()` interpolation.
//!
//! Implements the parts of CSS Color 4 (predefined spaces, Oklab/Oklch,
//! CIE Lab/LCH, missing and powerless components, premultiplied
//! interpolation, hue interpolation) and CSS Color 5 §2 (`color-mix()`) the
//! value parsers need. Colors keep their space and `none` components as an
//! [`AbsColor`] until they are resolved to a display [`Color`], which gamut
//! maps to sRGB by clipping each channel like Chrome does. Math runs in `f64`
//! with the matrices from the CSS Color 4 sample code.

use crate::values::Color;

/// A color space usable by the color functions and `color-mix()`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Space {
	/// `srgb`: gamma-encoded sRGB, components in `0..=1`.
	Srgb,
	/// `srgb-linear`: linear-light sRGB, components in `0..=1`.
	SrgbLinear,
	/// `hsl`: hue in degrees, saturation and lightness in `0..=1`.
	Hsl,
	/// `hwb`: hue in degrees, whiteness and blackness in `0..=1`.
	Hwb,
	/// `lab`: CIE Lab (D50), `L` in `0..=100`.
	Lab,
	/// `lch`: CIE LCH (D50), `L` in `0..=100`, hue in degrees.
	Lch,
	/// `oklab`: `L` in `0..=1`.
	Oklab,
	/// `oklch`: `L` in `0..=1`, hue in degrees.
	Oklch,
	/// `xyz-d50`.
	XyzD50,
	/// `xyz` / `xyz-d65`.
	XyzD65,
}

/// Analogous-component categories (CSS Color 4 §12.2), used to carry missing
/// components across a conversion.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
	/// `r`, `x`.
	Red,
	/// `g`, `y`.
	Green,
	/// `b`, `z`.
	Blue,
	/// `L`, `l`.
	Lightness,
	/// `C`, `s`.
	Colorfulness,
	/// `H`, `h`.
	Hue,
	/// Lab-like `a`.
	OpponentA,
	/// Lab-like `b`.
	OpponentB,
	/// Components without analogues (`hwb`'s whiteness and blackness).
	Other,
}

impl Space {
	/// Looks up a `color-mix()` color space by its lowercase name.
	#[must_use]
	pub fn from_name(name: &str) -> Option<Self> {
		Some(match name {
			"srgb" => Self::Srgb,
			"srgb-linear" => Self::SrgbLinear,
			"hsl" => Self::Hsl,
			"hwb" => Self::Hwb,
			"lab" => Self::Lab,
			"lch" => Self::Lch,
			"oklab" => Self::Oklab,
			"oklch" => Self::Oklch,
			"xyz-d50" => Self::XyzD50,
			"xyz" | "xyz-d65" => Self::XyzD65,
			_ => return None,
		})
	}

	/// Index of the hue component in polar spaces.
	#[must_use]
	pub const fn hue_index(self) -> Option<usize> {
		match self {
			Self::Hsl | Self::Hwb => Some(0),
			Self::Lch | Self::Oklch => Some(2),
			_ => None,
		}
	}

	/// Analogous-component category of each component.
	const fn categories(self) -> [Category; 3] {
		use Category::{Blue, Colorfulness, Green, Hue, Lightness, OpponentA, OpponentB, Other, Red};
		match self {
			Self::Srgb | Self::SrgbLinear | Self::XyzD50 | Self::XyzD65 => [Red, Green, Blue],
			Self::Hsl => [Hue, Colorfulness, Lightness],
			Self::Hwb => [Hue, Other, Other],
			Self::Lab | Self::Oklab => [Lightness, OpponentA, OpponentB],
			Self::Lch | Self::Oklch => [Lightness, Colorfulness, Hue],
		}
	}
}

/// A `<hue-interpolation-method>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HueMethod {
	/// `shorter hue` (the default).
	#[default]
	Shorter,
	/// `longer hue`.
	Longer,
	/// `increasing hue`.
	Increasing,
	/// `decreasing hue`.
	Decreasing,
}

/// A color in a specific space; `None` components are missing (`none`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbsColor {
	/// The space `components` are expressed in.
	pub space:      Space,
	/// The three color components in the space's natural ranges.
	pub components: [Option<f32>; 3],
	/// Alpha in `0..=1`.
	pub alpha:      Option<f32>,
}

/// Chroma below which an Oklch hue is powerless.
const OKLCH_EPSILON: f64 = 2e-4;
/// Chroma below which a CIE LCH hue is powerless.
const LCH_EPSILON: f64 = 0.015;
/// Saturation (`0..=1`) below which an HSL hue is powerless; also the
/// whiteness + blackness margin below `1` for HWB.
const HSL_EPSILON: f64 = 1e-5;

impl AbsColor {
	/// Wraps a straight-alpha sRGB color.
	#[must_use]
	pub const fn from_srgb(c: Color) -> Self {
		Self {
			space:      Space::Srgb,
			components: [Some(c.r), Some(c.g), Some(c.b)],
			alpha:      Some(c.a),
		}
	}

	/// Resolves to a display color: converts to sRGB, clips each channel to
	/// `0..=1` and treats missing components (and alpha) as zero.
	#[must_use]
	pub fn to_color(self) -> Color {
		let srgb = self.convert(Space::Srgb);
		let [r, g, b] = srgb.components.map(|c| c.unwrap_or(0.0).clamp(0.0, 1.0));
		Color::new(r, g, b, self.alpha.unwrap_or(0.0).clamp(0.0, 1.0))
	}

	/// Converts to `space`, carrying missing components to analogous
	/// components and marking powerless hues (near-zero chroma or
	/// saturation) as missing.
	#[must_use]
	pub fn convert(self, space: Space) -> Self {
		if self.space == space {
			return self;
		}
		let values = self.components.map(|c| f64::from(c.unwrap_or(0.0)));
		let converted = from_xyz_d65(space, to_xyz_d65(self.space, values));
		#[allow(clippy::cast_possible_truncation, reason = "f32 is the storage precision")]
		let mut components = converted.map(|v| Some(v as f32));
		let source = self.space.categories();
		let target = space.categories();
		for (value, category) in self.components.iter().zip(source) {
			if value.is_some() || category == Category::Other {
				continue;
			}
			if let Some(index) = target.iter().position(|&c| c == category) {
				components[index] = None;
			}
		}
		if let Some(hue) = space.hue_index()
			&& hue_is_powerless(space, converted)
		{
			components[hue] = None;
		}
		Self { space, components, alpha: self.alpha }
	}
}

/// Whether the hue of polar `values` in `space` carries no information.
fn hue_is_powerless(space: Space, values: [f64; 3]) -> bool {
	match space {
		Space::Oklch => values[1] < OKLCH_EPSILON,
		Space::Lch => values[1] < LCH_EPSILON,
		Space::Hsl => values[1] < HSL_EPSILON,
		Space::Hwb => values[1] + values[2] >= 1.0 - HSL_EPSILON,
		_ => false,
	}
}

/// Mixes two colors per CSS Color 5 `color-mix()`.
///
/// `p1`/`p2` are the optional operand percentages as fractions in `0..=1`.
/// Returns `None` when both percentages are zero (an invalid mix).
#[must_use]
pub fn mix(
	space: Space,
	hue_method: HueMethod,
	first: AbsColor,
	p1: Option<f32>,
	second: AbsColor,
	p2: Option<f32>,
) -> Option<AbsColor> {
	let (p1, p2) = match (p1, p2) {
		(None, None) => (0.5, 0.5),
		(Some(p1), None) => (p1, 1.0 - p1),
		(None, Some(p2)) => (1.0 - p2, p2),
		(Some(p1), Some(p2)) => (p1, p2),
	};
	let sum = p1 + p2;
	if sum <= 0.0 {
		return None;
	}
	let alpha_multiplier = sum.min(1.0);
	let mut mixed = interpolate(space, hue_method, first, second, p2 / sum);
	mixed.alpha = mixed.alpha.map(|a| a * alpha_multiplier);
	Some(mixed)
}

/// Premultiplied interpolation of `first`→`second` at `t` in `space`
/// (CSS Color 4 §12).
fn interpolate(
	space: Space,
	hue_method: HueMethod,
	first: AbsColor,
	second: AbsColor,
	t: f32,
) -> AbsColor {
	let mut a = first.convert(space);
	let mut b = second.convert(space);
	for (x, y) in a.components.iter_mut().zip(&mut b.components) {
		fill_missing(x, y);
	}
	fill_missing(&mut a.alpha, &mut b.alpha);
	let hue = space.hue_index();
	if let Some(h) = hue
		&& let (Some(h1), Some(h2)) = (a.components[h], b.components[h])
	{
		let (h1, h2) = fix_hues(hue_method, h1.rem_euclid(360.0), h2.rem_euclid(360.0));
		a.components[h] = Some(h1);
		b.components[h] = Some(h2);
	}
	let premultiply = |c: &mut AbsColor| {
		if let Some(alpha) = c.alpha {
			for (i, v) in c.components.iter_mut().enumerate() {
				if Some(i) != hue {
					*v = v.map(|v| v * alpha);
				}
			}
		}
	};
	premultiply(&mut a);
	premultiply(&mut b);
	let lerp = |x: Option<f32>, y: Option<f32>| Some(x? + (y? - x?) * t);
	let alpha = lerp(a.alpha, b.alpha);
	let mut components = [0, 1, 2].map(|i| lerp(a.components[i], b.components[i]));
	for (i, v) in components.iter_mut().enumerate() {
		if Some(i) == hue {
			*v = v.map(|h| h.rem_euclid(360.0));
		} else if let Some(alpha) = alpha
			&& alpha > 0.0
		{
			*v = v.map(|v| v / alpha);
		}
	}
	AbsColor { space, components, alpha }
}

/// Replaces a missing component with the other color's value.
const fn fill_missing(a: &mut Option<f32>, b: &mut Option<f32>) {
	match (*a, *b) {
		(None, Some(v)) => *a = Some(v),
		(Some(v), None) => *b = Some(v),
		_ => {},
	}
}

/// Adjusts two hues in `0..360` for `method` (CSS Color 4 §12.4).
fn fix_hues(method: HueMethod, mut h1: f32, mut h2: f32) -> (f32, f32) {
	let delta = h2 - h1;
	match method {
		HueMethod::Shorter => {
			if delta > 180.0 {
				h1 += 360.0;
			} else if delta < -180.0 {
				h2 += 360.0;
			}
		},
		HueMethod::Longer => {
			if 0.0 < delta && delta < 180.0 {
				h1 += 360.0;
			} else if -180.0 < delta && delta <= 0.0 {
				h2 += 360.0;
			}
		},
		HueMethod::Increasing => {
			if delta < 0.0 {
				h2 += 360.0;
			}
		},
		HueMethod::Decreasing => {
			if delta > 0.0 {
				h1 += 360.0;
			}
		},
	}
	(h1, h2)
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

/// A 3×3 row-major matrix.
type Matrix3 = [[f64; 3]; 3];

/// Linear sRGB → XYZ (D65).
const LINEAR_SRGB_TO_XYZ: Matrix3 = [
	[0.412_390_799_265_959_34, 0.357_584_339_383_878, 0.180_480_788_401_834_3],
	[0.212_639_005_871_510_27, 0.715_168_678_767_756, 0.072_192_315_360_733_71],
	[0.019_330_818_715_591_82, 0.119_194_779_794_625_98, 0.950_532_152_249_660_7],
];

/// XYZ (D65) → linear sRGB.
const XYZ_TO_LINEAR_SRGB: Matrix3 = [
	[3.240_969_941_904_522_6, -1.537_383_177_570_094, -0.498_610_760_293_003_4],
	[-0.969_243_636_280_879_6, 1.875_967_501_507_720_2, 0.041_555_057_407_175_59],
	[0.055_630_079_696_993_66, -0.203_976_958_888_976_52, 1.056_971_514_242_878_6],
];

/// XYZ (D65) → Oklab LMS.
const XYZ_TO_LMS: Matrix3 = [
	[0.819_022_437_996_703, 0.361_906_260_052_890_4, -0.128_873_781_520_987_9],
	[0.032_983_653_932_388_5, 0.929_286_861_586_343_4, 0.036_144_666_350_642_4],
	[0.048_177_189_359_624_2, 0.264_239_531_752_730_8, 0.633_547_828_469_430_9],
];

/// Oklab LMS → XYZ (D65).
const LMS_TO_XYZ: Matrix3 = [
	[1.226_879_875_845_924_3, -0.557_814_994_460_217_1, 0.281_391_045_665_964_7],
	[-0.040_575_745_214_800_8, 1.112_286_803_280_317, -0.071_711_058_065_516_4],
	[-0.076_372_936_674_660_1, -0.421_493_332_402_243_2, 1.586_924_019_836_781_6],
];

/// Non-linear LMS → Oklab.
const LMS_TO_OKLAB: Matrix3 = [
	[0.210_454_268_309_314, 0.793_617_774_702_305_4, -0.004_072_043_011_619_3],
	[1.977_998_532_431_168_4, -2.428_592_242_048_58, 0.450_593_709_617_411],
	[0.025_904_042_465_547_8, 0.782_771_712_457_529_6, -0.808_675_754_923_077_4],
];

/// Oklab → non-linear LMS.
const OKLAB_TO_LMS: Matrix3 = [
	[1.0, 0.396_337_777_376_174_9, 0.215_803_757_309_913_6],
	[1.0, -0.105_561_345_815_658_6, -0.063_854_172_825_813_3],
	[1.0, -0.089_484_177_529_811_9, -1.291_485_548_019_409_2],
];

/// Bradford chromatic adaptation D65 → D50.
const D65_TO_D50: Matrix3 = [
	[1.047_929_792_544_996_9, 0.022_946_870_601_609_652, -0.050_192_266_289_205_24],
	[0.029_627_808_770_055_99, 0.990_434_426_753_879_9, -0.017_073_799_063_418_826],
	[-0.009_243_040_646_204_504, 0.015_055_191_490_298_152, 0.751_874_281_428_137_1],
];

/// Bradford chromatic adaptation D50 → D65.
const D50_TO_D65: Matrix3 = [
	[0.955_473_421_488_075, -0.023_098_454_948_764_71, 0.063_259_243_200_570_72],
	[-0.028_369_709_333_863_7, 1.009_995_398_081_304_1, 0.021_041_441_191_917_323],
	[0.012_314_014_864_481_998, -0.020_507_649_298_898_964, 1.330_365_926_242_124],
];

/// D50 reference white.
const D50_WHITE: [f64; 3] = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

/// CIE Lab `κ`.
const LAB_KAPPA: f64 = 24389.0 / 27.0;
/// CIE Lab `ε`.
const LAB_EPSILON: f64 = 216.0 / 24389.0;

/// `m · v`.
fn mul(m: &Matrix3, v: [f64; 3]) -> [f64; 3] {
	m.map(|row| row[0].mul_add(v[0], row[1].mul_add(v[1], row[2] * v[2])))
}

/// sRGB transfer function decode (sign-preserving).
fn srgb_to_linear(c: f64) -> f64 {
	let abs = c.abs();
	if abs < 0.040_45 {
		c / 12.92
	} else {
		((abs + 0.055) / 1.055).powf(2.4).copysign(c)
	}
}

/// sRGB transfer function encode (sign-preserving).
fn linear_to_srgb(c: f64) -> f64 {
	let abs = c.abs();
	if abs > 0.003_130_8 {
		1.055_f64.mul_add(abs.powf(1.0 / 2.4), -0.055).copysign(c)
	} else {
		c * 12.92
	}
}

/// Polar `[L, C, H]` → rectangular `[L, a, b]`.
fn polar_to_rect([l, c, h]: [f64; 3]) -> [f64; 3] {
	let (sin, cos) = h.to_radians().sin_cos();
	[l, c * cos, c * sin]
}

/// Rectangular `[L, a, b]` → polar `[L, C, H]`.
fn rect_to_polar([l, a, b]: [f64; 3]) -> [f64; 3] {
	[l, a.hypot(b), b.atan2(a).to_degrees().rem_euclid(360.0)]
}

/// HSL (`s`, `l` in `0..=1`) → gamma-encoded sRGB.
fn hsl_to_srgb([h, s, l]: [f64; 3]) -> [f64; 3] {
	let h = h.rem_euclid(360.0) / 30.0;
	let chroma = s * l.min(1.0 - l);
	let f = |n: f64| {
		let k = (n + h) % 12.0;
		chroma.mul_add(-(k - 3.0).min(9.0 - k).clamp(-1.0, 1.0), l)
	};
	[f(0.0), f(8.0), f(4.0)]
}

/// Gamma-encoded sRGB → HSL (`s`, `l` in `0..=1`); achromatic hue is `0`.
fn srgb_to_hsl([r, g, b]: [f64; 3]) -> [f64; 3] {
	let max = r.max(g).max(b);
	let min = r.min(g).min(b);
	let l = f64::midpoint(min, max);
	let d = max - min;
	let (mut h, mut s) = (0.0, 0.0);
	if d != 0.0 {
		s = if l == 0.0 || l == 1.0 {
			0.0
		} else {
			(max - l) / l.min(1.0 - l)
		};
		h = if max == r {
			(g - b) / d + if g < b { 6.0 } else { 0.0 }
		} else if max == g {
			(b - r) / d + 2.0
		} else {
			(r - g) / d + 4.0
		} * 60.0;
	}
	if s < 0.0 {
		h += 180.0;
		s = -s;
	}
	[h.rem_euclid(360.0), s, l]
}

/// HWB → gamma-encoded sRGB.
fn hwb_to_srgb([h, w, b]: [f64; 3]) -> [f64; 3] {
	if w + b >= 1.0 {
		let gray = w / (w + b);
		return [gray; 3];
	}
	hsl_to_srgb([h, 1.0, 0.5]).map(|c| c.mul_add(1.0 - w - b, w))
}

/// Gamma-encoded sRGB → HWB.
fn srgb_to_hwb(rgb: [f64; 3]) -> [f64; 3] {
	let [h, ..] = srgb_to_hsl(rgb);
	let [r, g, b] = rgb;
	[h, r.min(g).min(b), 1.0 - r.max(g).max(b)]
}

/// CIE Lab (D50) → XYZ (D50).
fn lab_to_xyz_d50([l, a, b]: [f64; 3]) -> [f64; 3] {
	let f1 = (l + 16.0) / 116.0;
	let f0 = a / 500.0 + f1;
	let f2 = f1 - b / 200.0;
	let cube_or_linear = |f: f64| {
		if f.powi(3) > LAB_EPSILON {
			f.powi(3)
		} else {
			116.0_f64.mul_add(f, -16.0) / LAB_KAPPA
		}
	};
	let y = if l > LAB_KAPPA * LAB_EPSILON {
		f1.powi(3)
	} else {
		l / LAB_KAPPA
	};
	let xyz = [cube_or_linear(f0), y, cube_or_linear(f2)];
	[0, 1, 2].map(|i| xyz[i] * D50_WHITE[i])
}

/// XYZ (D50) → CIE Lab (D50).
fn xyz_d50_to_lab(xyz: [f64; 3]) -> [f64; 3] {
	let f = [0, 1, 2].map(|i| {
		let v = xyz[i] / D50_WHITE[i];
		if v > LAB_EPSILON {
			v.cbrt()
		} else {
			LAB_KAPPA.mul_add(v, 16.0) / 116.0
		}
	});
	[116.0_f64.mul_add(f[1], -16.0), 500.0 * (f[0] - f[1]), 200.0 * (f[1] - f[2])]
}

/// Oklab → XYZ (D65).
fn oklab_to_xyz(lab: [f64; 3]) -> [f64; 3] {
	mul(&LMS_TO_XYZ, mul(&OKLAB_TO_LMS, lab).map(|c| c.powi(3)))
}

/// XYZ (D65) → Oklab.
fn xyz_to_oklab(xyz: [f64; 3]) -> [f64; 3] {
	mul(&LMS_TO_OKLAB, mul(&XYZ_TO_LMS, xyz).map(f64::cbrt))
}

/// Components in `space` → XYZ (D65).
fn to_xyz_d65(space: Space, v: [f64; 3]) -> [f64; 3] {
	let srgb = |rgb: [f64; 3]| mul(&LINEAR_SRGB_TO_XYZ, rgb.map(srgb_to_linear));
	match space {
		Space::Srgb => srgb(v),
		Space::SrgbLinear => mul(&LINEAR_SRGB_TO_XYZ, v),
		Space::Hsl => srgb(hsl_to_srgb(v)),
		Space::Hwb => srgb(hwb_to_srgb(v)),
		Space::Lab => mul(&D50_TO_D65, lab_to_xyz_d50(v)),
		Space::Lch => mul(&D50_TO_D65, lab_to_xyz_d50(polar_to_rect(v))),
		Space::Oklab => oklab_to_xyz(v),
		Space::Oklch => oklab_to_xyz(polar_to_rect(v)),
		Space::XyzD50 => mul(&D50_TO_D65, v),
		Space::XyzD65 => v,
	}
}

/// XYZ (D65) → components in `space`.
fn from_xyz_d65(space: Space, xyz: [f64; 3]) -> [f64; 3] {
	let srgb = || mul(&XYZ_TO_LINEAR_SRGB, xyz).map(linear_to_srgb);
	match space {
		Space::Srgb => srgb(),
		Space::SrgbLinear => mul(&XYZ_TO_LINEAR_SRGB, xyz),
		Space::Hsl => srgb_to_hsl(srgb()),
		Space::Hwb => srgb_to_hwb(srgb()),
		Space::Lab => xyz_d50_to_lab(mul(&D65_TO_D50, xyz)),
		Space::Lch => rect_to_polar(xyz_d50_to_lab(mul(&D65_TO_D50, xyz))),
		Space::Oklab => xyz_to_oklab(xyz),
		Space::Oklch => rect_to_polar(xyz_to_oklab(xyz)),
		Space::XyzD50 => mul(&D65_TO_D50, xyz),
		Space::XyzD65 => xyz,
	}
}
