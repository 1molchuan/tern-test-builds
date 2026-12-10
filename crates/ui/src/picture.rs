//! Pictures: an SVG document rendered once to pixels for an export (Copy
//! Image, PNG export, the agent's canvas shots, the image viewer's color
//! readout), never for something drawn every frame.
//!
//! [`Ui::picture`] queues a [`Picture`]. Natively the next frame
//! ([`crate::Document::scene`], or [`crate::Document::render_pictures`] when
//! the window is hidden) draws the document through its retained GPU
//! drawing (`stencil-svg-gfx`, the drawing the screen shows) into offscreen
//! tiles no larger than the device allows and reads them back
//! ([`render`]); the app's callback gets the pixels in a later
//! [`run_callbacks`](crate::run_callbacks). The browser cannot read the GPU
//! back, so there the page rasterizes the document's standalone SVG with its
//! own renderer, through the hook the web host installs
//! ([`set_web_rasterizer`]).
//!
//! ```ignore
//! let picture = Picture::at_scale(svg, 2.0).expect("a drawable size");
//! app.ui.picture(picture, |app, pixels| {
//! 	if let Some(bitmap) = pixels {
//! 		app.copy_image(bitmap.unpremultiply());
//! 	}
//! });
//! ```

use std::{cell::RefCell, rc::Rc};

use stencil_color::{Rgb8, Rgba8};
pub use stencil_image::{PixelRect, PremulBitmap};
use stencil_media::Svg;
use stencil_thread::Wake;

use crate::{ClipboardData, HasUi, Ui};

/// Most pixels one picture reads back (1 GiB of RGBA): larger requests
/// answer `None` instead of exhausting memory.
pub const MAX_PIXELS: u64 = 1 << 28;

/// Longest side of one offscreen tile ([`render`]): 64 MiB of RGBA, so an
/// export never holds a texture of the device's full limit.
#[cfg(native)]
const MAX_TILE: u32 = 4096;

/// An SVG document to render once: the document stretched over a `size`
/// pixel grid, of which `region` is returned.
#[derive(Clone, Debug)]
pub struct Picture {
	/// The document.
	pub svg:           Svg,
	/// The whole output grid in pixels; the document's viewport is
	/// stretched over it.
	pub size:          [u32; 2],
	/// The part of the grid to return, clamped to it; `None` returns the
	/// whole grid.
	pub region:        Option<PixelRect>,
	/// Opaque color under the document; transparent when `None`.
	pub background:    Option<Rgba8>,
	/// `currentColor` where the document sets no `color` of its own.
	pub current_color: Rgb8,
}

impl Picture {
	/// `svg` stretched over `size` pixels, whole, transparent, `currentColor`
	/// black.
	pub const fn new(svg: Svg, size: [u32; 2]) -> Self {
		Self { svg, size, region: None, background: None, current_color: Rgb8::BLACK }
	}

	/// `svg` at `scale` pixels per CSS px ([`Svg::pixel_size`]: each side
	/// rounded up); `None` when that grid is empty or not finite.
	pub fn at_scale(svg: Svg, scale: f32) -> Option<Self> {
		let size = svg.pixel_size(scale)?;
		Some(Self::new(svg, size))
	}

	/// The whole SVG at the requested pixel density, capped at 16 megapixels for
	/// Copy Image.
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "positive pixel dimensions clamped to the copy budget"
	)]
	pub fn for_copy(svg: Svg, scale: f32) -> Option<Self> {
		const PIXELS: u32 = 16_000_000;
		if !(scale.is_finite() && scale > 0.0) {
			return None;
		}
		let size = svg.size();
		let (w, h) = (f64::from(size.w), f64::from(size.h));
		let scale = f64::from(scale).min((f64::from(PIXELS) / (w * h)).sqrt());
		let width = ((w * scale).ceil() as u32).clamp(1, PIXELS);
		let height = ((h * scale).ceil() as u32).clamp(1, PIXELS / width);
		Some(Self::new(svg, [width, height]))
	}

	/// [`Self::region`] clamped to the grid: the pixels the picture returns.
	pub fn bounds(&self) -> PixelRect {
		let [width, height] = self.size;
		let grid = PixelRect::new(0, 0, width, height);
		self.region.map_or(grid, |region| region.intersect(grid))
	}
}

/// Requests waiting for the next paint, and how each is answered.
#[cfg(native)]
#[derive(Default)]
pub(crate) struct PictureState {
	/// Queued by [`Ui::picture`], rendered at the next paint.
	pending: Vec<Job>,
}

/// A queued picture and where its pixels go.
#[cfg(native)]
struct Job {
	picture: Picture,
	answer:  Answer,
}

/// A picture's answer as its callback polls it.
#[derive(Default)]
enum Slot {
	/// Not rendered yet.
	#[default]
	Waiting,
	/// Rendered: its pixels, or `None` when it could not be drawn.
	Done(Option<PremulBitmap>),
}

/// Where a picture's pixels go: the slot its callback polls, and the wake
/// that runs that callback.
struct Answer {
	slot: Rc<RefCell<Slot>>,
	wake: Wake,
}

impl Answer {
	fn send(self, pixels: Option<PremulBitmap>) {
		*self.slot.borrow_mut() = Slot::Done(pixels);
		self.wake.wake();
	}
}

impl<A: 'static> Ui<A> {
	/// Renders `picture` once and runs `then` with its premultiplied pixels
	/// (`None` when it cannot be drawn: an empty or oversized grid, a lost
	/// GPU, a browser that cannot load it) in a later
	/// [`run_callbacks`](crate::run_callbacks). Natively the next paint draws
	/// it on the GPU; in the browser the page rasterizes it.
	pub fn picture(
		&mut self,
		picture: Picture,
		then: impl FnOnce(&mut A, Option<PremulBitmap>) + 'static,
	) {
		let slot = Rc::new(RefCell::new(Slot::Waiting));
		let answer = Answer { slot: Rc::clone(&slot), wake: self.work_wake() };
		// Natively the wake asks for the frame that renders it, even with
		// nothing else to paint; the browser answers on its own.
		#[cfg(native)]
		{
			answer.wake.wake();
			self.doc.pictures.pending.push(Job { picture, answer });
		}
		#[cfg(wasm)]
		web::rasterize(&picture, answer);
		let mut then = Some(then);
		self.after_work(move |app| {
			let Slot::Done(pixels) = slot.take() else {
				return false;
			};
			if let Some(then) = then.take() {
				then(app, pixels);
			}
			true
		});
	}
}

/// Puts `picture` on the clipboard beside `data`'s other flavors.
///
/// `put` gets the data to write, its image `scale` pixels per point (`None`
/// when the picture could not be drawn). The picture's [`Picture::region`]
/// must be `None`.
///
/// Natively the image is the picture rendered on the GPU ([`Ui::picture`]),
/// so `put` runs after the next paint. In the browser `put` runs at once
/// with the picture's standalone SVG as [`ClipboardData::svg_image`]: the
/// page draws it inside the copy's user gesture, where a later clipboard
/// write could be refused.
pub fn copy<A: HasUi>(
	app: &mut A,
	picture: Picture,
	scale: f64,
	data: ClipboardData,
	put: impl FnOnce(&mut A, Option<ClipboardData>) + 'static,
) {
	debug_assert!(picture.region.is_none(), "a clipboard image is the whole picture");
	#[cfg(native)]
	app.ui().picture(picture, move |app, pixels| {
		let data = pixels.map(|bitmap| {
			let bitmap = bitmap.unpremultiply();
			let image = stencil_input::Image {
				width: bitmap.width,
				height: bitmap.height,
				scale,
				pixels: bitmap.pixels.into(),
				template: false,
			};
			ClipboardData { image: Some(image), ..data }
		});
		put(app, data);
	});
	#[cfg(wasm)]
	{
		let [width, height] = picture.size;
		let svg = web::standalone(&picture);
		let svg_image = Some(stencil_input::SvgImage { svg, width, height, scale });
		put(app, Some(ClipboardData { svg_image, ..data }));
	}
}

impl crate::Document {
	/// Whether a picture waits for the next paint ([`Ui::picture`]).
	#[cfg_attr(
		wasm,
		expect(clippy::unused_self, reason = "the page answers pictures without a paint")
	)]
	pub(crate) const fn picture_pending(&self) -> bool {
		#[cfg(native)]
		return !self.pictures.pending.is_empty();
		#[cfg(wasm)]
		return false;
	}
}

#[cfg(native)]
impl crate::Document {
	/// Renders the pictures queued since the last paint ([`Ui::picture`]).
	/// [`Self::scene`] does it with every paint; a driver that skips painting
	/// (a hidden window) calls it so exports still answer.
	pub fn render_pictures(&mut self, gpu: &stencil_gfx::Gpu, renderer: &mut stencil_gfx::Renderer) {
		if self.pictures.pending.is_empty() {
			return;
		}
		for Job { picture, answer } in std::mem::take(&mut self.pictures.pending) {
			answer.send(render(gpu, renderer, &mut self.fonts, &picture));
		}
		renderer.release_side_canvases();
	}
}

/// Renders `picture` on `gpu` now and reads its pixels back.
///
/// Offscreen tiles of at most 4096 px a side (and the device's largest
/// texture) are each drawn through the document's retained drawing and
/// copied into the result.
/// Blocks on the GPU, so only for one-off exports ([`Ui::picture`]), tools
/// and tests. `None` when the region holds more than [`MAX_PIXELS`] or the
/// GPU fails to draw or read a tile.
#[cfg(native)]
pub fn render(
	gpu: &stencil_gfx::Gpu,
	renderer: &mut stencil_gfx::Renderer,
	glyphs: &mut dyn stencil_gfx::GlyphSource,
	picture: &Picture,
) -> Option<PremulBitmap> {
	let tile = gpu.device.caps().max_texture_size.min(MAX_TILE);
	render_tiled(gpu, renderer, glyphs, picture, tile)
}

/// [`render`] in tiles of at most `tile` pixels a side.
#[cfg(native)]
fn render_tiled(
	gpu: &stencil_gfx::Gpu,
	renderer: &mut stencil_gfx::Renderer,
	glyphs: &mut dyn stencil_gfx::GlyphSource,
	picture: &Picture,
	tile: u32,
) -> Option<PremulBitmap> {
	use stencil_color::{PremulRgba8, Rgba};
	use stencil_gfx::{Rect, Scene};
	use stencil_svg_gfx::Look;

	let bounds = picture.bounds();
	let count = u64::from(bounds.width) * u64::from(bounds.height);
	if count > MAX_PIXELS {
		return None;
	}
	let _span =
		tracing::debug_span!("picture", width = bounds.width, height = bounds.height).entered();
	let (width, height) = (bounds.width, bounds.height);
	if count == 0 {
		return Some(PremulBitmap { width, height, pixels: Vec::new() });
	}
	let tile = tile.max(1);
	let [grid_w, grid_h] = picture.size;
	let clear = picture.background.map_or(Rgba::TRANSPARENT, Rgba::from);
	let look =
		Look { current: Rgba::from(picture.current_color.with_alpha(255)), ..Look::default() };
	let drawing = picture.svg.drawing();
	let mut draw = |x: u32, y: u32, size: [u32; 2]| {
		let mut scene = Scene::new();
		let rect = Rect::new(-(x as f32), -(y as f32), grid_w as f32, grid_h as f32);
		drawing.draw(&mut scene, rect, &look);
		renderer.render_to_premul_rgba(gpu, &scene, glyphs, size, 1.0, clear)
	};
	if width <= tile && height <= tile {
		let pixels = draw(bounds.x, bounds.y, [width, height])?;
		return Some(PremulBitmap { width, height, pixels });
	}
	let mut pixels = vec![PremulRgba8::default(); usize::try_from(count).ok()?];
	let row = width as usize;
	for top in (0..height).step_by(tile as usize) {
		for left in (0..width).step_by(tile as usize) {
			let w = tile.min(width - left);
			let h = tile.min(height - top);
			let tile_pixels = draw(bounds.x + left, bounds.y + top, [w, h])?;
			for (line, src) in tile_pixels.chunks_exact(w as usize).enumerate() {
				let at = (top as usize + line) * row + left as usize;
				pixels[at..at + w as usize].copy_from_slice(src);
			}
		}
	}
	Some(PremulBitmap { width, height, pixels })
}

/// Installs the page's SVG rasterizer, which every [`Ui::picture`] in the
/// browser goes through: the web host's (`stencil-window`), before the app
/// runs.
#[cfg(wasm)]
pub fn set_web_rasterizer(rasterize: impl Fn(WebJob) + 'static) {
	web::RASTERIZER.with(|cell| *cell.borrow_mut() = Some(Box::new(rasterize)));
}

/// One picture for the page to rasterize ([`set_web_rasterizer`]).
#[cfg(wasm)]
pub struct WebJob {
	/// The document as standalone SVG, its background and `currentColor`
	/// written in.
	pub svg:    String,
	/// The whole grid in pixels the document is stretched over.
	pub size:   [u32; 2],
	/// The pixels to return, inside the grid.
	pub region: PixelRect,
	/// Takes the region's premultiplied pixels, or `None` when the page could
	/// not draw the document.
	pub done:   Box<dyn FnOnce(Option<PremulBitmap>)>,
}

#[cfg(wasm)]
mod web {
	use std::cell::RefCell;

	use stencil_svg::WriteOptions;

	use super::{Answer, MAX_PIXELS, Picture, PremulBitmap, WebJob};

	/// What [`super::set_web_rasterizer`] installs.
	type Rasterizer = Box<dyn Fn(WebJob)>;

	thread_local! {
		/// The page's rasterizer ([`super::set_web_rasterizer`]).
		pub(super) static RASTERIZER: RefCell<Option<Rasterizer>> = const { RefCell::new(None) };
	}

	/// `picture`'s document as standalone SVG, its background and
	/// `currentColor` written in: what the page draws.
	pub(super) fn standalone(picture: &Picture) -> String {
		picture.svg.to_svg_string(&WriteOptions {
			background: picture.background,
			current_color: Some(picture.current_color),
			..WriteOptions::default()
		})
	}

	/// Hands `picture` to the page's rasterizer, answering `None` without one.
	pub(super) fn rasterize(picture: &Picture, answer: Answer) {
		let region = picture.bounds();
		if u64::from(region.width) * u64::from(region.height) > MAX_PIXELS {
			answer.send(None);
			return;
		}
		if region.is_empty() {
			let empty =
				PremulBitmap { width: region.width, height: region.height, pixels: Vec::new() };
			answer.send(Some(empty));
			return;
		}
		let job = WebJob {
			svg: standalone(picture),
			size: picture.size,
			region,
			done: Box::new(move |pixels| answer.send(pixels)),
		};
		RASTERIZER.with(|cell| {
			if let Some(rasterize) = cell.borrow().as_ref() {
				rasterize(job);
			} else {
				tracing::warn!("no page rasterizer for a picture");
				(job.done)(None);
			}
		});
	}
}

#[cfg(all(test, native))]
mod tests {
	use stencil_color::{PremulRgba8, Rgb8, Rgba8};
	use stencil_media::Svg;

	use super::{Picture, PixelRect, PremulBitmap, render, render_tiled};
	use crate::{HasUi, Ui, gfx, text::FontSystem};

	struct App {
		ui:  Ui<Self>,
		/// The answers delivered, in order.
		got: Vec<Option<PremulBitmap>>,
	}

	impl HasUi for App {
		fn ui(&mut self) -> &mut Ui<Self> {
			&mut self.ui
		}
	}

	/// Red on the left half; `currentColor` on the lower right quarter.
	const HALVES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="6"><rect width="6" height="6" fill="#ff0000"/><rect x="6" y="3" width="6" height="3" fill="currentColor"/></svg>"##;

	#[test]
	fn a_region_arrives_after_the_next_paint_over_its_background() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut app = App { ui: Ui::new(), got: Vec::new() };
		let svg = Svg::parse(HALVES, None).expect("parses");
		let blue = Rgba8([0, 0, 255, 255]);
		let picture = Picture {
			region: Some(PixelRect::new(8, 2, 32, 20)),
			background: Some(blue),
			current_color: Rgb8([0, 255, 0]),
			..Picture::new(svg, [48, 24])
		};
		app.ui.picture(picture, |app, pixels| app.got.push(pixels));
		assert!(app.got.is_empty(), "nothing before a paint");
		app.ui.update(0.0);
		app.ui.scene(&gpu, &mut renderer);
		crate::run_callbacks(&mut app);
		let [Some(bitmap)] = app.got.as_slice() else {
			panic!("one drawn answer, got {}", app.got.len());
		};
		// The grid is the document at 4x; the region starts at grid (8, 2).
		assert_eq!((bitmap.width, bitmap.height), (32, 20));
		assert_eq!(bitmap.pixel(0, 0), PremulRgba8([255, 0, 0, 255]));
		assert_eq!(bitmap.pixel(15, 19), PremulRgba8([255, 0, 0, 255]));
		assert_eq!(bitmap.pixel(16, 0), blue.premultiply(), "the background shows");
		assert_eq!(bitmap.pixel(31, 19), PremulRgba8([0, 255, 0, 255]), "currentColor");
	}

	#[test]
	fn an_enlarged_copy_stays_within_the_pixel_budget_after_rounding() {
		let svg = Svg::parse(HALVES, None).expect("parses");
		let [w, h] = Picture::for_copy(svg, 1000.0).expect("a grid").size;
		assert!(u64::from(w) * u64::from(h) <= 16_000_000);
		assert!(w.abs_diff(2 * h) <= 2 && w >= 5656);
	}

	/// A circle and a diagonal gradient: antialiased edges cross every seam.
	const CURVES: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="23" height="17"><defs><linearGradient id="g" x2="1" y2="1"><stop stop-color="#0af"/><stop offset="1" stop-color="#f50" stop-opacity=".4"/></linearGradient></defs><rect width="23" height="17" fill="url(#g)"/><circle cx="11.3" cy="8.7" r="7.1" fill="#123" fill-opacity=".7"/></svg>"##;

	#[test]
	fn tiles_meet_without_seams() {
		let Ok(gpu) = gfx::Gpu::new() else {
			return;
		};
		let mut renderer = gfx::Renderer::new(&gpu);
		let mut fonts = FontSystem::new();
		let svg = Svg::parse(CURVES, None).expect("parses");
		let picture = Picture::at_scale(svg, 3.0).expect("a grid");
		let whole = render(&gpu, &mut renderer, &mut fonts, &picture).expect("drawn");
		let tiled = render_tiled(&gpu, &mut renderer, &mut fonts, &picture, 16).expect("drawn");
		assert_eq!((whole.width, whole.height), (69, 51));
		// The rasterizer's edge coverage depends slightly on where a path
		// meets the target's edge; measured: 8 edge pixels of 3519 differ, by
		// at most 5 levels. A seam would differ along whole rows or columns.
		let worst = whole
			.pixels
			.iter()
			.zip(&tiled.pixels)
			.flat_map(|(a, b)| a.0.into_iter().zip(b.0).map(|(a, b)| a.abs_diff(b)))
			.max();
		assert!(worst <= Some(8), "tiles differ by {worst:?} levels");
	}
}
