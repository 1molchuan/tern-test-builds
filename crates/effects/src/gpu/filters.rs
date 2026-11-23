//! The spatial filter passes: analytic lens, ripple, variable blur,
//! snapshot warp and dissolve, each a registered gfx filter sampling in the
//! layer's (or backdrop's) local plane ([`gfx::Spatial`]).

use std::{borrow::Cow, sync::LazyLock};

use smallvec::smallvec;
use stencil_math::{Vec2, Vec3};
use stencil_ui::gfx;

/// Refraction through retained analytic geometry, without displacement-map
/// rasterization.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticLens {
	/// Shared local geometry that defines the refracting edge.
	pub shape:    gfx::ShapeSet,
	/// Per-channel displacement strength in local px.
	pub strength: Vec3,
	/// Interior edge-band width in local px.
	pub band:     f32,
	/// Source Gaussian sigma in local px before refraction.
	pub pre_blur: f32,
}

/// A propagating, exponentially decaying radial distortion in local px.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ripple {
	/// Wave origin in the layer's local logical pixels.
	pub center:    Vec2,
	/// Elapsed time in seconds.
	pub time:      f32,
	/// Maximum displacement in logical pixels.
	pub amplitude: f32,
	/// Angular oscillation frequency in radians per second.
	pub frequency: f32,
	/// Exponential attenuation rate per second.
	pub decay:     f32,
	/// Wavefront travel speed in logical pixels per second.
	pub speed:     f32,
}

/// Param row `i`, zero when absent.
fn row(params: &[[f32; 4]], i: usize) -> [f32; 4] {
	params.get(i).copied().unwrap_or_default()
}

/// Registers a spatial pass.
fn spatial(
	label: &'static str,
	wgsl: &'static str,
	margin: fn(&[[f32; 4]]) -> f32,
	passes: u8,
	spatial: gfx::Spatial,
) -> gfx::FilterKind {
	gfx::register_filter(gfx::FilterDesc {
		label,
		wgsl: Cow::Borrowed(wgsl),
		margin,
		passes,
		spatial: Some(spatial),
	})
}

/// Analytic lens: params `[strength, band]`, `[pre-blur, 0, 0, 0]`.
static LENS: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
	fn margin(p: &[[f32; 4]]) -> f32 {
		let strength = row(p, 0);
		3.0 * row(p, 1)[0].max(0.0) + strength[..3].iter().fold(0.0_f32, |m, s| m.max(s.abs()))
	}
	fn pre_blur(p: &[[f32; 4]]) -> f32 {
		row(p, 1)[0]
	}
	spatial("stencil analytic lens", include_str!("lens.wgsl"), margin, 1, gfx::Spatial {
		pre_blur: Some(pre_blur),
		..gfx::Spatial::default()
	})
});

/// Ripple: params `[center, time, amplitude]`, `[frequency, decay, speed, 0]`.
static RIPPLE: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
	fn margin(p: &[[f32; 4]]) -> f32 {
		row(p, 0)[3].abs()
	}
	spatial("stencil ripple", include_str!("ripple.wgsl"), margin, 1, gfx::Spatial::default())
});

/// Variable blur: params `[sigma, 0, 0, 0]`, zeros, then its area when it
/// has one; the mask is `aux`.
static BLUR: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
	fn margin(p: &[[f32; 4]]) -> f32 {
		3.0 * row(p, 0)[0].max(0.0)
	}
	fn area(p: &[[f32; 4]]) -> Option<gfx::Rect> {
		p.get(2).copied().map(gfx::Rect::from_array)
	}
	spatial("stencil variable blur", include_str!("blur.wgsl"), margin, 2, gfx::Spatial {
		clamp: true,
		area: Some(area),
		..gfx::Spatial::default()
	})
});

/// Snapshot warp: params `[target]`, `[progress, curvature, 0, 0]`.
static WARP: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
	const fn margin(_: &[[f32; 4]]) -> f32 {
		0.0
	}
	fn target(p: &[[f32; 4]]) -> Option<gfx::Rect> {
		p.first().copied().map(gfx::Rect::from_array)
	}
	spatial("stencil snapshot warp", include_str!("warp.wgsl"), margin, 1, gfx::Spatial {
		target: Some(target),
		..gfx::Spatial::default()
	})
});

/// Dissolve: params `[progress, seed low 16 bits, seed high 16 bits, 0]`.
static DISSOLVE: LazyLock<gfx::FilterKind> = LazyLock::new(|| {
	const fn margin(_: &[[f32; 4]]) -> f32 {
		0.0
	}
	spatial("stencil dissolve", include_str!("dissolve.wgsl"), margin, 1, gfx::Spatial::default())
});

/// Registers every pass.
pub(super) fn register() {
	for kind in [&LENS, &RIPPLE, &BLUR, &WARP, &DISSOLVE] {
		LazyLock::force(kind);
	}
}

/// Pushes the analytic lens filter of `lens` (its pre-blur feeds the
/// refraction pass) onto `out`.
pub fn analytic_lens(lens: AnalyticLens, out: &mut Vec<gfx::Filter>) {
	let (r, g, b) = (lens.strength.x, lens.strength.y, lens.strength.z);
	out.push(gfx::Filter::Custom {
		kind:   *LENS,
		params: smallvec![[r, g, b, lens.band.max(0.0)], [lens.pre_blur, 0.0, 0.0, 0.0]],
		aux:    None,
		shape:  Some(lens.shape),
	});
}

/// The ripple filter of `ripple`.
pub fn ripple(ripple: Ripple) -> gfx::Filter {
	let Ripple { center, time, amplitude, frequency, decay, speed } = ripple;
	gfx::Filter::Custom {
		kind:   *RIPPLE,
		params: smallvec![[center[0], center[1], time, amplitude], [
			frequency,
			decay.max(0.0),
			speed,
			0.0
		]],
		aux:    None,
		shape:  None,
	}
}

/// Spatial Gaussian blur of up to `sigma` local px scaled by the coverage of
/// `mask` (A8 coverage or RGBA alpha) stretched over the local filter
/// bounds.
///
/// `area`: where the mask can be above zero (local px), outside
/// which the blur leaves its input as is; a layer whose only content is a
/// fragment reference then blurs just that band of the fragment's canvas.
/// A removed mask skips the filter.
pub fn variable_blur(mask: gfx::ImageId, sigma: f32, area: Option<gfx::Rect>) -> gfx::Filter {
	let mut params = smallvec![[sigma.max(0.0), 0.0, 0.0, 0.0], [0.0; 4]];
	if let Some(area) = area {
		params.push(area.to_array());
	}
	gfx::Filter::Custom { kind: *BLUR, params, aux: Some(mask), shape: None }
}

/// Curved inverse-mapped contraction from the layer bounds toward the local
/// `target` at normalized `progress`.
///
/// `curvature` is a finite signed bend strength (0 straight, 0.35 the default
/// genie, which nonfinite values take). The layer's raster grows over `target`.
pub fn snapshot_warp(progress: f32, target: gfx::Rect, curvature: f32) -> gfx::Filter {
	let curvature = if curvature.is_finite() {
		curvature
	} else {
		0.35
	};
	gfx::Filter::Custom {
		kind:   *WARP,
		params: smallvec![target.to_array(), [progress.clamp(0.0, 1.0), curvature, 0.0, 0.0]],
		aux:    None,
		shape:  None,
	}
}

/// Deterministic spatial alpha dissolve: `progress` 0 intact, 1 empty;
/// `seed` selects the removal pattern.
pub fn dissolve(progress: f32, seed: u32) -> gfx::Filter {
	gfx::Filter::Custom {
		kind:   *DISSOLVE,
		params: smallvec![[
			progress.clamp(0.0, 1.0),
			f32::from((seed & 0xffff) as u16),
			f32::from((seed >> 16) as u16),
			0.0
		]],
		aux:    None,
		shape:  None,
	}
}
