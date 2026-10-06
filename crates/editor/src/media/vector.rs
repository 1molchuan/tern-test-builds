//! SVG: parsed once on a worker, rasterized at the zoom the view shows.
//!
//! Two rasters draw, coarse under sharp: the **cover**, the whole drawing
//! at about the fitted size (at most [`COVER_SIDE`] px), and the **sharp**
//! raster, the visible region (plus a margin for small pans) at the current
//! zoom × device scale. While a gesture runs both scale with the camera; the
//! sharp raster is redone [`SETTLE_MS`] after the camera comes to rest when
//! its scale or region no longer matches. A live edit re-parses and redoes
//! both at once, keeping the old ones on screen until the new ones land.
//! The pixel readout rasterizes the one pixel under the pointer on a worker.

use std::sync::Arc;

use stencil_color::Rgba8;
use stencil_image::{
	Limits, PixelRect, PremulBitmap,
	svg::{Svg, system_fonts, usvg},
};
use stencil_ui::{
	ImageKey, Ui,
	gfx::{ImageData, ImageFormat},
};

use super::{camera::Camera, paint::Draw};
use crate::{
	Waker,
	limits::SVG_RASTER_PIXELS,
	work::{self, Budget, Handle, Task},
};

/// Quiet time after the camera stops before a sharp raster is redone (ms).
pub const SETTLE_MS: f64 = 120.0;
/// Longest side of the cover raster (px).
const COVER_SIDE: f32 = 2048.0;
/// Margin around the visible region a sharp raster covers, as a share of
/// the region's size on each side.
const MARGIN: f32 = 0.25;
/// Scales closer than this (relative) count as equal.
const SCALE_EPS: f32 = 0.005;
/// Raster limits.
const LIMITS: Limits = Limits { side: 16_384, pixels: SVG_RASTER_PIXELS };

/// Parses SVG source on a worker, with the installed fonts so its text
/// draws.
pub struct Parse {
	/// The source.
	pub bytes: Arc<[u8]>,
}

impl Task for Parse {
	type Out = Result<Arc<Svg>, String>;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let _span = tracing::debug_span!("svg_parse", bytes = self.bytes.len()).entered();
		let options = usvg::Options { fontdb: system_fonts(), ..usvg::Options::default() };
		out.push(
			Svg::parse_with(&self.bytes, &options)
				.map(Arc::new)
				.map_err(|err| err.to_string()),
		);
		true
	}
}

/// A raster finished: its scale, the region of the whole raster it covers,
/// and its pixels.
type Rastered = (f32, PixelRect, Result<PremulBitmap, String>);

/// Rasterizes (a region of) an SVG on a worker.
struct RasterTask {
	/// The drawing.
	svg:   Arc<Svg>,
	/// Device px per SVG px.
	scale: f32,
	/// The region (`None`: all).
	clip:  Option<PixelRect>,
}

impl Task for RasterTask {
	type Out = Rastered;

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Rastered>) -> bool {
		let _span = tracing::trace_span!("svg_raster", scale = self.scale).entered();
		let whole = self
			.svg
			.pixel_size(self.scale)
			.map_or_else(PixelRect::default, |[w, h]| PixelRect::new(0, 0, w, h));
		let clip = self.clip.map_or(whole, |c| c.intersect(whole));
		let bitmap = self
			.svg
			.rasterize(self.scale, Some(clip), LIMITS)
			.map_err(|err| err.to_string());
		out.push((self.scale, clip, bitmap));
		true
	}
}

/// Reads the color of one rendered pixel on a worker.
struct PixelTask {
	/// The drawing.
	svg:   Arc<Svg>,
	/// Device px per SVG px.
	scale: f32,
	/// The pixel in raster px.
	at:    (u32, u32),
}

impl Task for PixelTask {
	type Out = ((u32, u32), Rgba8);

	fn run(&mut self, _budget: &Budget, out: &mut Vec<Self::Out>) -> bool {
		let clip = PixelRect::new(self.at.0, self.at.1, 1, 1);
		if let Ok(px) = self.svg.rasterize(self.scale, Some(clip), LIMITS)
			&& let Some(&p) = px.pixels.first()
		{
			out.push((self.at, p.unpremultiply()));
		}
		true
	}
}

/// A raster on the GPU.
struct Raster {
	/// Its texture.
	key:   ImageKey,
	/// Device px per SVG px it was drawn at.
	scale: f32,
	/// The region of the whole raster it covers.
	clip:  PixelRect,
	/// The drawing's size when it was drawn (SVG px).
	size:  [f32; 2],
	/// The whole raster's size at that scale.
	whole: [u32; 2],
	/// Drawn from the current source (false after a live edit, until
	/// replaced).
	fresh: bool,
}

impl Raster {
	/// Its rectangle in SVG px.
	fn rect(&self) -> [f32; 4] {
		let fx = self.size[0] / self.whole[0].max(1) as f32;
		let fy = self.size[1] / self.whole[1].max(1) as f32;
		[
			self.clip.x as f32 * fx,
			self.clip.y as f32 * fy,
			self.clip.width as f32 * fx,
			self.clip.height as f32 * fy,
		]
	}
}

/// A shown SVG (see the module docs).
pub struct Vector {
	/// The parsed drawing.
	pub svg:   Arc<Svg>,
	/// The whole-drawing raster.
	cover:     Option<Raster>,
	/// The visible-region raster.
	sharp:     Option<Raster>,
	/// The cover being drawn.
	cover_job: Option<(f32, Handle<Rastered>)>,
	/// The sharp raster being drawn, and its region.
	sharp_job: Option<(f32, PixelRect, Handle<Rastered>)>,
	/// Since when the camera has been still (ms).
	quiet:     Option<f64>,
	/// The pixel readout in flight, and the last answer.
	probe:     Option<Handle<((u32, u32), Rgba8)>>,
	/// The last pixel read: raster px and color.
	pub read:  Option<((u32, u32), Rgba8)>,
	/// The last raster error.
	pub error: Option<String>,
}

impl Vector {
	/// Shows `svg`.
	pub const fn new(svg: Arc<Svg>) -> Self {
		Self {
			svg,
			cover: None,
			sharp: None,
			cover_job: None,
			sharp_job: None,
			quiet: None,
			probe: None,
			read: None,
			error: None,
		}
	}

	/// The drawing was edited: shows `svg` once its rasters land.
	pub fn replace(&mut self, svg: Arc<Svg>) {
		self.svg = svg;
		self.cover_job = None;
		self.sharp_job = None;
		self.probe = None;
		self.read = None;
		for r in [&mut self.cover, &mut self.sharp].into_iter().flatten() {
			r.fresh = false;
		}
	}

	/// The drawing changed and its new cover has not landed: redo the
	/// rasters without waiting for the camera.
	fn stale(&self) -> bool {
		self.cover.as_ref().is_none_or(|c| !c.fresh)
	}

	/// The intrinsic size (CSS px).
	pub fn size(&self) -> [f32; 2] {
		self.svg.size()
	}

	/// Whether something is on screen.
	pub const fn visible(&self) -> bool {
		self.cover.is_some() || self.sharp.is_some()
	}

	/// Whether rasters are being drawn.
	pub const fn busy(&self) -> bool {
		self.cover_job.is_some() || self.sharp_job.is_some()
	}

	/// Brings the rasters up to date for `camera` at device scale `dpr` and
	/// time `now`; writes the textures to draw. Returns true while a raster
	/// is due later (the settle timer) or being drawn.
	pub fn update<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		camera: &Camera,
		dpr: f32,
		now: f64,
		wake: &Waker,
		draws: &mut Vec<Draw>,
	) -> bool {
		let size = self.size();
		// Landed rasters.
		if let Some((_, job)) = &self.cover_job {
			let mut got = None;
			if job.drain(|r| got = Some(r)) {
				self.cover_job = None;
			}
			if let Some(new) = got.and_then(|r| self.land(ui, r, size)) {
				if let Some(old) = self.cover.replace(new) {
					ui.remove_image(old.key);
				}
				// A sharp raster of the old source goes with it.
				if self.sharp.as_ref().is_some_and(|s| !s.fresh)
					&& let Some(old) = self.sharp.take()
				{
					ui.remove_image(old.key);
				}
			}
		}
		if let Some((_, _, job)) = &self.sharp_job {
			let mut got = None;
			if job.drain(|r| got = Some(r)) {
				self.sharp_job = None;
			}
			if let Some(new) = got.and_then(|r| self.land(ui, r, size))
				&& let Some(old) = self.sharp.replace(new)
			{
				ui.remove_image(old.key);
			}
		}
		let stale = self.stale();
		// The camera's rest.
		if camera.busy() {
			self.quiet = None;
		} else if self.quiet.is_none() {
			self.quiet = Some(now);
		}
		let settled = self.quiet.is_some_and(|at| now - at >= SETTLE_MS) || stale;
		// The cover: about the fitted size.
		let longest = size[0].max(size[1]).max(1.0);
		let want = (camera.fit_k() * dpr)
			.min(COVER_SIDE / longest)
			.max(1.0 / longest);
		let cover_off = self
			.cover
			.as_ref()
			.is_none_or(|c| (c.scale / want - 1.0).abs() > 0.25)
			|| stale;
		if cover_off && self.cover_job.is_none() && (settled || self.cover.is_none()) {
			let job = work::spawn(
				RasterTask { svg: Arc::clone(&self.svg), scale: want, clip: None },
				Arc::clone(wake),
			);
			self.cover_job = Some((want, job));
		}
		// The sharp raster, once the camera rests.
		let scale = camera.pose().k * dpr;
		let fits_cover = self
			.cover
			.as_ref()
			.is_some_and(|c| c.clip.x == 0 && ((c.scale / scale) - 1.0).abs() < SCALE_EPS);
		if let Some([w, h]) = self.svg.pixel_size(scale)
			&& !fits_cover
		{
			let vis = camera.visible();
			let need = region(vis, scale, [w, h], 0.0);
			let good =
				self.sharp.as_ref().is_some_and(|s| {
					(s.scale / scale - 1.0).abs() < SCALE_EPS && contains(s.clip, need)
				}) || self.sharp_job.as_ref().is_some_and(|(s, clip, _)| {
					(s / scale - 1.0).abs() < SCALE_EPS && contains(*clip, need)
				});
			if !good && settled && !need.is_empty() {
				let mut clip = region(vis, scale, [w, h], MARGIN);
				if u64::from(clip.width) * u64::from(clip.height) > SVG_RASTER_PIXELS {
					clip = need;
				}
				let job = work::spawn(
					RasterTask { svg: Arc::clone(&self.svg), scale, clip: Some(clip) },
					Arc::clone(wake),
				);
				self.sharp_job = Some((scale, clip, job));
			}
		} else if fits_cover && let Some(old) = self.sharp.take() {
			ui.remove_image(old.key);
		}
		draws.clear();
		if let Some(c) = &self.cover {
			draws.push(Draw { rect: c.rect(), key: c.key });
		}
		// Sharp detail of one source never draws over the other's cover.
		let fresh = self.cover.as_ref().is_none_or(|c| c.fresh);
		if let Some(s) = self.sharp.as_ref().filter(|s| s.fresh == fresh) {
			draws.push(Draw { rect: s.rect(), key: s.key });
		}
		self.busy() || (self.quiet.is_some_and(|at| now - at < SETTLE_MS) && !camera.busy())
	}

	/// Uploads a finished raster.
	fn land<A: 'static>(
		&mut self,
		ui: &mut Ui<A>,
		(scale, clip, bitmap): Rastered,
		size: [f32; 2],
	) -> Option<Raster> {
		let bitmap = match bitmap {
			Ok(b) if b.width > 0 && b.height > 0 => b,
			Ok(_) => return None,
			Err(err) => {
				self.error = Some(err);
				return None;
			},
		};
		self.error = None;
		let whole = self.svg.pixel_size(scale).unwrap_or([1, 1]);
		let key = ui.add_image(ImageData {
			width:  bitmap.width,
			height: bitmap.height,
			format: ImageFormat::Rgba8Premul,
			bytes:  bytemuck::allocation::cast_vec(bitmap.pixels),
		});
		Some(Raster { key, scale, clip, size, whole, fresh: true })
	}

	/// Asks for the color under SVG point `at` at the shown scale (answered
	/// by [`Self::probed`]).
	pub fn probe(&mut self, at: [f32; 2], scale: f32, wake: &Waker) {
		let Some([w, h]) = self.svg.pixel_size(scale) else {
			return;
		};
		let size = self.size();
		let px = ((at[0] / size[0] * w as f32) as u32).min(w - 1);
		let py = ((at[1] / size[1] * h as f32) as u32).min(h - 1);
		if self.read.is_some_and(|(p, _)| p == (px, py)) {
			return;
		}
		self.probe = Some(work::spawn(
			PixelTask { svg: Arc::clone(&self.svg), scale, at: (px, py) },
			Arc::clone(wake),
		));
	}

	/// The color a probe found, once it lands (true when it changed).
	pub fn probed(&mut self) -> bool {
		let Some(probe) = &self.probe else {
			return false;
		};
		let mut got = None;
		let done = probe.drain(|r| got = Some(r));
		if done {
			self.probe = None;
		}
		if got.is_some() && got != self.read {
			self.read = got;
			return true;
		}
		false
	}

	/// Releases every texture.
	pub fn release<A: 'static>(&mut self, ui: &mut Ui<A>) {
		for r in [self.cover.take(), self.sharp.take()].into_iter().flatten() {
			ui.remove_image(r.key);
		}
		self.cover_job = None;
		self.sharp_job = None;
	}
}

/// The raster-px region of a `whole`-sized raster at `scale` covering SVG
/// rectangle `vis` (`[x0, y0, x1, y1]`) plus `margin` of its size per side.
fn region(vis: [f32; 4], scale: f32, whole: [u32; 2], margin: f32) -> PixelRect {
	let (mw, mh) = ((vis[2] - vis[0]) * margin, (vis[3] - vis[1]) * margin);
	let x0 = ((vis[0] - mw) * scale).floor().max(0.0) as u32;
	let y0 = ((vis[1] - mh) * scale).floor().max(0.0) as u32;
	let x1 = (((vis[2] + mw) * scale).ceil().max(0.0) as u32).min(whole[0]);
	let y1 = (((vis[3] + mh) * scale).ceil().max(0.0) as u32).min(whole[1]);
	if x1 <= x0 || y1 <= y0 {
		PixelRect::default()
	} else {
		PixelRect::new(x0, y0, x1 - x0, y1 - y0)
	}
}

/// Whether `outer` covers `inner`.
const fn contains(outer: PixelRect, inner: PixelRect) -> bool {
	inner.x >= outer.x
		&& inner.y >= outer.y
		&& inner.x + inner.width <= outer.x + outer.width
		&& inner.y + inner.height <= outer.y + outer.height
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn regions_cover_the_visible_part_with_a_margin() {
		let r = region([10.0, 10.0, 20.0, 30.0], 2.0, [100, 100], 0.0);
		assert_eq!(r, PixelRect::new(20, 20, 20, 40));
		let m = region([10.0, 10.0, 20.0, 30.0], 2.0, [100, 100], 0.25);
		assert!(contains(m, r) && m != r);
		// Clamped to the raster.
		assert_eq!(
			region([0.0, 0.0, 100.0, 100.0], 1.0, [50, 60], 0.5),
			PixelRect::new(0, 0, 50, 60)
		);
	}
}
