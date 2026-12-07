use std::sync::Arc;

use stencil_color::{PremulRgba8, Rgb8};
use stencil_gfx::{
	DeferredImage, DeferredPixels, DeferredRaster, Scene, Turbulence, TurbulenceDesc, deferred_grid,
	deferred_id,
};
use stencil_math::{Affine2, Rect, Size, Vec2};
use stencil_svg::{ImageKind, ImageNode, ImageRendering, Node, RasterImage};
use stencil_svg_raster::{Canvas, Space, draw_node};

/// Retained source pixels or a GPU noise producer at the final raster density.
#[derive(Clone, Debug)]
pub struct Raster(RasterSource);

#[derive(Clone, Debug)]
enum RasterSource {
	Image(Arc<Source>),
	Noise(Arc<Noise>),
}

impl Raster {
	pub(super) fn image(image: &ImageNode, raster: &Arc<RasterImage>) -> Self {
		Self::new(image.bounding_box, image.size, image.rendering_mode, raster)
	}

	pub(super) fn new(
		bounds: Rect,
		size: Size,
		rendering_mode: ImageRendering,
		raster: &Arc<RasterImage>,
	) -> Self {
		let node = Node::Image(Box::new(ImageNode {
			id: String::new(),
			visible: true,
			size,
			rendering_mode,
			kind: ImageKind::Raster(raster.clone()),
			abs_transform: Affine2::IDENTITY,
			bounding_box: bounds,
		}));
		Self(RasterSource::Image(Arc::new(Source { id: deferred_id(), bounds, node })))
	}

	pub(super) fn noise(desc: TurbulenceDesc) -> Self {
		Self(RasterSource::Noise(Arc::new(Noise {
			id:    deferred_id(),
			noise: Turbulence::new(desc),
		})))
	}

	pub(super) fn bounds(&self) -> Rect {
		match &self.0 {
			RasterSource::Image(source) => source.bounds,
			RasterSource::Noise(source) => source.bounds(),
		}
	}

	pub(super) fn draw(&self, scene: &mut Scene, transform: Affine2) {
		let source: Arc<dyn DeferredRaster>;
		let transform = match &self.0 {
			RasterSource::Noise(noise) => {
				source = noise.clone();
				transform
			},
			RasterSource::Image(image) => {
				source = image.clone();
				if let Some(crop) = image.info().0.glyph_crop() {
					if crop.is_empty() {
						return;
					}
					// Use the cropped glyph grid, not the strike's transparent
					// margin.
					transform * Affine2::from_translation(crop.origin())
				} else {
					transform
				}
			},
		};
		scene.deferred(&source, transform);
	}
}

#[derive(Debug)]
struct Noise {
	id:    u64,
	noise: Turbulence,
}

impl DeferredRaster for Noise {
	fn id(&self) -> u64 {
		self.id
	}

	fn bounds(&self) -> Rect {
		self.noise.crop()
	}

	fn rasterize(&self, _scale: f32, _clip: Rect) -> Option<DeferredPixels> {
		// The planner renders this source with its GPU turbulence pass.
		None
	}

	fn turbulence(&self) -> Option<&Turbulence> {
		Some(&self.noise)
	}
}

#[derive(Debug)]
struct Source {
	id:     u64,
	bounds: Rect,
	node:   Node,
}

impl Source {
	fn info(&self) -> (&RasterImage, ImageRendering) {
		let Node::Image(image) = &self.node else {
			unreachable!("deferred image owns an image node")
		};
		let ImageKind::Raster(raster) = &image.kind else {
			unreachable!("only raster images need deferred decoding")
		};
		(raster, image.rendering_mode)
	}
}

impl DeferredRaster for Source {
	fn id(&self) -> u64 {
		self.id
	}

	fn bounds(&self) -> Rect {
		self
			.info()
			.0
			.glyph_crop()
			.map_or(self.bounds, |crop| Rect::from_origin_size(Vec2::ZERO, crop.size()))
	}

	fn image(&self) -> Option<DeferredImage<'_>> {
		let (raster, rendering) = self.info();
		if raster.glyph_crop().is_some() {
			return None;
		}
		let pixels = raster.pixels()?;
		Some(DeferredImage {
			size:     [pixels.width, pixels.height],
			pixels:   &pixels.data,
			sampling: rendering.sampling(),
		})
	}

	fn rasterize(&self, scale: f32, clip: Rect) -> Option<DeferredPixels> {
		let grid = deferred_grid(self.bounds(), scale, clip)?;
		let (image, _) = self.info();
		image.pixels()?;
		let offset = image
			.glyph_crop()
			.map_or_else(|| self.bounds.origin(), |crop| -crop.origin());
		let [width, height] = grid.size;
		let count = (width as usize).checked_mul(height as usize)?;
		let mut data = Vec::new();
		data.try_reserve_exact(count).ok()?;
		data.resize(count, PremulRgba8::default());
		let transform = Affine2::from_scale_angle_translation(
			Vec2::splat(scale),
			0.0,
			offset * scale - grid.origin,
		);
		draw_node(&self.node, Space::Parent, transform, Rgb8::BLACK, &mut Canvas {
			width,
			height,
			pixels: &mut data,
		});
		Some(DeferredPixels::from_premul(width, height, data, grid.placement))
	}
}
