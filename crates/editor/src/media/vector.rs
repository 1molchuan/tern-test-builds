//! SVG: parsed once on a worker and retained as vector drawing operations;
//! the worker measures its backdrop on a small raster too.
//!
//! The painter draws the retained SVG at the camera's current transform;
//! panning and zooming need no background raster work. The parsed source is
//! shared with explicit bitmap export and the one-pixel readout worker.

use std::{convert::identity, sync::Arc};

use stencil_code::work::{self, Budget, Handle, Task};
use stencil_color::Rgba8;
use stencil_math::{Size, Vec2};
use stencil_media::{Limits, RasterOptions, Region, Svg, SvgFonts, Target};
use stencil_thread::Wake;

use super::backdrop::Backdrop;

/// The longer side (px) of the raster an SVG's backdrop is measured on.
const MEASURE_SIDE: f32 = 256.0;

/// Parses SVG source and retains its drawing on a worker, with the
/// document's SVG fonts (the installed fonts and the registered faces) so
/// its text draws.
pub struct Parse {
	/// The source.
	pub bytes: Arc<[u8]>,
	/// The fonts used to draw text on the worker.
	pub fonts: SvgFonts,
}

impl Task for Parse {
	type Out = Result<Vector, String>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let _span = tracing::debug_span!("svg_parse", bytes = self.bytes.len()).entered();
		out.push(
			Svg::parse(&self.bytes, Some(&self.fonts))
				.map(|svg| {
					let backdrop = backdrop(&svg);
					svg.drawing();
					Vector { svg, backdrop, probe: None, read: None }
				})
				.map_err(|err| err.to_string()),
		);
		true
	}
}

/// What `svg` reads on, measured on a raster [`MEASURE_SIDE`] px on its
/// longer side (the checkerboard when it does not render).
fn backdrop(svg: &Svg) -> Backdrop {
	let size = svg.size();
	let target = Target::Scale(MEASURE_SIDE / size.w.max(size.h));
	svg.rasterize(&RasterOptions { target, ..Default::default() })
		.map_or(Backdrop::Checker, |raster| Backdrop::of(&raster, identity))
}

/// A pixel in the SVG rendered at a particular device scale.
#[derive(Clone, Copy, PartialEq)]
struct Pixel {
	/// Device px per SVG px.
	scale: f32,
	/// The pixel in raster px.
	at:    (u32, u32),
}

/// Reads the color of one rendered pixel on a worker.
struct PixelTask {
	/// The drawing.
	svg:   Svg,
	/// The requested pixel and scale.
	pixel: Pixel,
}

impl Task for PixelTask {
	type Out = Rgba8;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let (x, y) = self.pixel.at;
		let clip = Some(Region { x, y, width: 1, height: 1 });
		let limits = Limits { side: 1, pixels: 1 };
		let target = Target::Scale(self.pixel.scale);
		let options = RasterOptions { target, clip, limits, ..Default::default() };
		if let Ok(px) = self.svg.rasterize(&options)
			&& let Some(&p) = px.pixels.first()
		{
			out.push(p.unpremultiply());
		}
		true
	}
}

/// A shown SVG, ready to draw as soon as parsing finishes.
pub struct Vector {
	/// The parsed source for vector drawing, pixel readout and bitmap export.
	pub svg:      Svg,
	/// What shows under its transparent pixels.
	pub backdrop: Backdrop,
	/// The pixel readout in flight.
	probe:        Option<(Pixel, Handle<Rgba8>)>,
	/// The last pixel read and its color.
	read:         Option<(Pixel, Rgba8)>,
}

impl Vector {
	/// The intrinsic size (CSS px).
	pub fn size(&self) -> Size {
		self.svg.size()
	}

	/// Returns the color under SVG point `at` at the shown scale, or asks
	/// a worker for it (`None` until [`Self::probed`] lands the answer).
	pub fn probe(&mut self, at: Vec2, scale: f32, wake: &Wake) -> Option<Rgba8> {
		let size = self.size();
		let [w, h] = self.svg.pixel_size(Target::Scale(scale))?;
		let px = ((at.x / size.w * w as f32) as u32).min(w - 1);
		let py = ((at.y / size.h * h as f32) as u32).min(h - 1);
		let pixel = Pixel { scale, at: (px, py) };
		if let Some((_, color)) = self.read.filter(|(p, _)| *p == pixel) {
			return Some(color);
		}
		if self.probe.as_ref().is_none_or(|(p, _)| *p != pixel) {
			self.probe =
				Some((pixel, work::spawn(PixelTask { svg: self.svg.clone(), pixel }, wake.clone())));
		}
		None
	}

	/// The color a probe found, once it lands (true when it changed).
	pub fn probed(&mut self) -> bool {
		let Some((pixel, probe)) = &self.probe else {
			return false;
		};
		let mut got = None;
		let done = probe.drain(|color| got = Some((*pixel, color)));
		if done {
			self.probe = None;
		}
		if got.is_some() && got != self.read {
			self.read = got;
			return true;
		}
		false
	}
}
