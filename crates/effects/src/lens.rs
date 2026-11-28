//! `analytic-lens(<band>, <r> <g> <b> [, <pre-blur>])` (`filter`,
//! `backdrop-filter`): refraction inside the element's shape.
//!
//! The shape is `-stencil-shape`, else its rounded border box: within `band` of
//! the edge, each channel samples its source displaced inward by its signed
//! strength along the edge normal, after an optional Gaussian pre-blur.

use std::{
	fmt::{self, Display, Formatter},
	sync::LazyLock,
};

use stencil_math::Vec3;
use stencil_ui::{
	ComputedStyle, FilterCx, FilterFnDesc, FilterFnId,
	css::{Absolutize, Length, Native, NativeValue, PResult, Parser, Value, lerp_length},
	gfx,
};

use crate::{gpu, grammar};

/// `analytic-lens()`'s arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticLens {
	/// Positive refraction band width.
	pub band:     Length,
	/// Signed red, green and blue displacement distances.
	pub strength: [Length; 3],
	/// Gaussian sigma before refraction.
	pub pre_blur: Length,
}

/// `band, r g b[, pre-blur]`; a zero pre-blur is omitted.
impl Display for AnalyticLens {
	fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
		let [r, g, b] = &self.strength;
		write!(f, "{}, {r} {g} {b}", self.band)?;
		if self.pre_blur != Length::ZERO {
			write!(f, ", {}", self.pre_blur)?;
		}
		Ok(())
	}
}

impl Native for AnalyticLens {
	fn interpolate(&self, other: &Self, t: f32) -> Option<Self> {
		Some(Self {
			band:     lerp_length(&self.band, &other.band, t),
			strength: crate::lengths(&self.strength, &other.strength, t),
			pre_blur: lerp_length(&self.pre_blur, &other.pre_blur, t),
		})
	}

	fn absolutize(&mut self, cx: &mut dyn Absolutize) {
		cx.length(&mut self.band);
		self.strength.iter_mut().for_each(|l| cx.length(l));
		cx.length(&mut self.pre_blur);
	}
}

/// `analytic-lens()`.
static ID: LazyLock<FilterFnId> = LazyLock::new(|| {
	stencil_ui::register_filter_fn(FilterFnDesc {
		name: "analytic-lens",
		parse,
		identity: Some(identity),
		to_gfx,
		active: Some(active),
		spatial: true,
		reach: Some(reach),
		escapes: false,
	})
});

/// Registers `analytic-lens()`.
pub(crate) fn register() {
	LazyLock::force(&ID);
}

/// Parses the band, strengths and pre-blur.
fn parse(i: &mut Parser<'_>) -> PResult<Vec<Value>> {
	let band = grammar::positive_length(i, true)?;
	i.expect_comma()?;
	let strength = [grammar::length(i)?, grammar::length(i)?, grammar::length(i)?];
	let pre_blur = if grammar::comma(i) {
		grammar::positive_length(i, false)?
	} else {
		Length::ZERO
	};
	Ok(vec![Value::Native(NativeValue::new(AnalyticLens { band, strength, pre_blur }))])
}

/// The other side's lens with no refraction and no pre-blur (its band
/// kept).
fn identity(other: &[Value]) -> Option<Vec<Value>> {
	let lens = lens(other)?;
	Some(vec![Value::Native(NativeValue::new(AnalyticLens {
		band:     lens.band.clone(),
		strength: [Length::ZERO, Length::ZERO, Length::ZERO],
		pre_blur: Length::ZERO,
	}))])
}

/// The lens `args` hold.
fn lens(args: &[Value]) -> Option<&AnalyticLens> {
	args.first()?.native()
}

/// Whether the lens refracts or blurs anything.
fn active(_: &ComputedStyle, args: &[Value]) -> bool {
	lens(args)
		.is_some_and(|lens| lens.strength.iter().any(|s| !s.is_zero()) || !lens.pre_blur.is_zero())
}

/// `bounds` grown by the farthest displacement and the pre-blur's reach.
fn reach(style: &ComputedStyle, args: &[Value], size: gfx::Size, bounds: gfx::Rect) -> gfx::Rect {
	let (w, h) = (size.w, size.h);
	let Some(lens) = lens(args) else {
		return bounds;
	};
	let cx = style.length_context(w.min(h));
	let margin = lens
		.strength
		.iter()
		.map(|s| s.resolve(&cx).abs())
		.fold(0.0, f32::max)
		+ lens.pre_blur.resolve(&cx).max(0.0) * 3.0;
	if margin > 0.0 {
		bounds.outset(margin)
	} else {
		bounds
	}
}

/// The lens over the element's shape.
fn to_gfx(cx: &mut FilterCx<'_>, args: &[Value], out: &mut Vec<gfx::Filter>) {
	let Some(lens) = lens(args) else {
		return;
	};
	let (w, h) = (cx.size.w, cx.size.h);
	let lengths = cx.style.length_context(w.min(h));
	let strength = lens.strength.each_ref().map(|v| v.resolve(&lengths));
	let pre_blur = lens.pre_blur.resolve(&lengths).max(0.0);
	if strength == [0.0; 3] && pre_blur == 0.0 {
		return;
	}
	let shape = cx.shape();
	gpu::analytic_lens(
		gpu::AnalyticLens {
			shape,
			strength: Vec3::from(strength),
			band: lens.band.resolve(&lengths),
			pre_blur,
		},
		out,
	);
}
