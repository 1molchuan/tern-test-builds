use std::sync::Arc;

use stencil_math::Affine2;

use crate::{Stop, Vec2};

/// How a gradient extends past the interval covered by its stops.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Spread {
	/// Extend with the nearest endpoint color.
	#[default]
	Pad,
	/// Repeat the colors in order.
	Repeat,
	/// Repeat the colors, alternating forward and backward.
	Reflect,
}

/// A gradient with its own transform and spread, placed in path-local
/// coordinates.
#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
	pub(crate) transform: Affine2,
	pub(crate) geometry:  [f32; 4],
	pub(crate) focus:     [f32; 4],
	pub(crate) radial:    bool,
	pub(crate) spread:    Spread,
	pub(crate) stops:     Arc<[Stop]>,
}

impl Gradient {
	/// Constructs a linear gradient whose start and end map into path-local
	/// coordinates.
	pub const fn linear(
		transform: Affine2,
		start: Vec2,
		end: Vec2,
		spread: Spread,
		stops: Arc<[Stop]>,
	) -> Self {
		Self {
			transform,
			geometry: [start.x, start.y, end.x, end.y],
			focus: [0.0; 4],
			radial: false,
			spread,
			stops,
		}
	}

	/// Constructs a radial gradient whose outer and focal circles map into
	/// path-local coordinates.
	pub const fn radial(
		transform: Affine2,
		center: Vec2,
		radius: f32,
		focal: Vec2,
		focal_radius: f32,
		spread: Spread,
		stops: Arc<[Stop]>,
	) -> Self {
		Self {
			transform,
			geometry: [center.x, center.y, radius, 0.0],
			focus: [focal.x, focal.y, focal_radius, 0.0],
			radial: true,
			spread,
			stops,
		}
	}

	/// Returns the ordered straight-alpha color stops.
	pub fn stops(&self) -> &[Stop] {
		&self.stops
	}

	/// Multiplies every stop's alpha by `opacity` while preserving the gradient
	/// geometry.
	pub fn faded(&self, opacity: f32) -> Self {
		if opacity == 1.0 {
			return self.clone();
		}
		let stops = self
			.stops
			.iter()
			.map(|&stop| Stop { color: stop.color.fade(opacity), ..stop })
			.collect();
		Self {
			transform: self.transform,
			geometry: self.geometry,
			focus: self.focus,
			radial: self.radial,
			spread: self.spread,
			stops,
		}
	}

	/// Relocates this paint within its path-local coordinate space.
	pub fn translate(&mut self, dx: f32, dy: f32) {
		self.transform = Affine2::from_translation(Vec2::new(dx, dy)) * self.transform;
	}
}
