use std::sync::Arc;

use parking_lot::Mutex;
use stencil_color::{PremulRgba8, Rgb8, Rgba};
use stencil_gfx::{
	DeferredGrid, DeferredPixels, DeferredRaster, Scene, Turbulence, deferred_grid, deferred_id,
};
use stencil_math::{Affine2, Rect, Size, Vec2};
use stencil_svg::{Group, ImageKind, ImageNode, Node, Pixels, RasterImage};
use stencil_svg_raster::{Canvas, Limits, Space, draw_node};

/// A retained raster operation in the GPU scene.
#[derive(Clone, Debug)]
pub enum Raster {
	/// A source with known drawing bounds.
	Static(Arc<dyn DeferredRaster>),
	/// An image whose pixels can occupy only part of its scene bounds.
	Image(Arc<DeferredSvg>),
	/// A source that can depend on currentColor.
	Effect(Arc<ColoredEffect>),
}

/// A retained filtered or blended group with a currentColor raster cache.
#[derive(Debug)]
pub struct ColoredEffect {
	default:       Arc<dyn DeferredRaster>,
	node:          Arc<Node>,
	object_bounds: Rect,
	last:          Mutex<Option<(Rgb8, Arc<dyn DeferredRaster>)>>,
}

impl Raster {
	/// Retains the group with its visible bounds in parent coordinates.
	pub(super) fn effect(group: Group, bounds: Rect) -> Self {
		let object_bounds = group.bounding_box;
		let node = Arc::new(Node::Group(Box::new(group)));
		Self::Effect(Arc::new(ColoredEffect {
			default: DeferredSvg::effect(bounds, Arc::clone(&node), Rgb8::BLACK),
			node,
			object_bounds,
			last: Mutex::new(None),
		}))
	}

	pub(super) fn image(image: &ImageNode, raster: &Arc<RasterImage>) -> Self {
		let node = Node::Image(Box::new(ImageNode {
			id:             String::new(),
			visible:        image.visible,
			size:           image.size,
			rendering_mode: image.rendering_mode,
			kind:           ImageKind::Raster(Arc::clone(raster)),
			abs_transform:  Affine2::IDENTITY,
			bounding_box:   image.bounding_box,
		}));
		Self::Image(Arc::new(DeferredSvg {
			id:      deferred_id(),
			bounds:  image.bounding_box,
			content: Content::Image(node),
		}))
	}

	pub(super) fn noise(size: Size, turbulence: Turbulence) -> Self {
		Self::Static(Arc::new(DeferredSvg {
			id:      deferred_id(),
			bounds:  Rect::from_origin_size(Vec2::ZERO, size),
			content: Content::Noise(Box::new(turbulence)),
		}))
	}

	pub(super) fn bounds(&self) -> Rect {
		match self {
			Self::Static(source) => source.bounds(),
			Self::Image(source) => source.bounds,
			Self::Effect(effect) => effect.default.bounds(),
		}
	}

	pub(super) fn object_bounds(&self) -> Rect {
		match self {
			Self::Static(source) => source.bounds(),
			Self::Image(source) => source.bounds,
			Self::Effect(effect) => effect.object_bounds,
		}
	}

	pub(super) fn draw(&self, scene: &mut Scene, transform: Affine2, current: Rgba) {
		let transform = if let Self::Image(source) = self
			&& let Some(crop) = source.glyph_crop()
		{
			if crop.is_empty() {
				return;
			}
			// Keep the GPU sampling grid based on the cropped glyph, not on
			// the strike's transparent margin.
			transform * Affine2::from_translation(crop.origin())
		} else {
			transform
		};
		self.with_source(current, |source| scene.deferred(source, transform));
	}

	pub(super) fn with_source<T>(
		&self,
		current: Rgba,
		action: impl FnOnce(&Arc<dyn DeferredRaster>) -> T,
	) -> T {
		let effect = match self {
			Self::Static(source) => return action(source),
			Self::Image(source) => return action(&(Arc::clone(source) as Arc<dyn DeferredRaster>)),
			Self::Effect(effect) => effect,
		};
		let current = if current == Rgba::BLACK {
			Rgb8::BLACK
		} else {
			current.to_rgba8().rgb()
		};
		if current == Rgb8::BLACK {
			return action(&effect.default);
		}
		// A recorded scene can outlive this draw. Give each resolution of
		// currentColor an immutable source and a distinct renderer cache key.
		let mut last = effect.last.lock();
		if let Some((cached, source)) = &*last
			&& *cached == current
		{
			return action(source);
		}
		let (_, source) = last.insert((
			current,
			DeferredSvg::effect(effect.default.bounds(), Arc::clone(&effect.node), current),
		));
		action(source)
	}
}

/// An SVG raster source with stable scene geometry.
#[derive(Debug)]
pub struct DeferredSvg {
	id:      u64,
	bounds:  Rect,
	content: Content,
}

#[derive(Debug)]
enum Content {
	Image(Node),
	Effect { node: Arc<Node>, current: Rgb8, cache: Mutex<Option<(u32, Arc<Pixels>)>> },
	Noise(Box<Turbulence>),
}

impl DeferredSvg {
	fn glyph_crop(&self) -> Option<Rect> {
		let Content::Image(Node::Image(image)) = &self.content else {
			return None;
		};
		let ImageKind::Raster(raster) = &image.kind else {
			unreachable!()
		};
		raster.glyph_crop()
	}

	fn effect(bounds: Rect, node: Arc<Node>, current: Rgb8) -> Arc<dyn DeferredRaster> {
		Arc::new(Self {
			id: deferred_id(),
			bounds,
			content: Content::Effect { node, current, cache: Mutex::new(None) },
		})
	}
}

impl DeferredRaster for DeferredSvg {
	fn id(&self) -> u64 {
		self.id
	}

	fn bounds(&self) -> Rect {
		self
			.glyph_crop()
			.map_or(self.bounds, |crop| Rect::from_origin_size(Vec2::ZERO, crop.size()))
	}

	fn turbulence(&self) -> Option<&Turbulence> {
		match &self.content {
			Content::Noise(noise) => Some(noise),
			_ => None,
		}
	}

	fn rasterize(&self, scale: f32, clip: Rect) -> Option<DeferredPixels> {
		let grid = deferred_grid(self.bounds(), scale, clip)?;
		let pixels = match &self.content {
			Content::Image(node) => {
				let Node::Image(image) = node else {
					unreachable!()
				};
				let ImageKind::Raster(raster) = &image.kind else {
					unreachable!()
				};
				raster.pixels()?;
				let offset = raster
					.glyph_crop()
					.map_or_else(|| self.bounds.origin(), |crop| -crop.origin());
				render(node, &grid, scale, offset, Rgb8::BLACK)?
			},
			Content::Effect { node, current, cache } => {
				// Share a full render across tiles when it fits. Otherwise the
				// rasterizer still fetches the filter's input for this tile.
				let limits = Limits::INTERACTIVE;
				let full = deferred_grid(self.bounds, scale, self.bounds).filter(|full| {
					let [w, h] = full.size;
					w <= limits.side && h <= limits.side && u64::from(w) * u64::from(h) <= limits.pixels
				});
				if let Some(full) = full
					&& (grid.origin != full.origin || grid.size != full.size)
				{
					let input = {
						let mut cache = cache.lock();
						if let Some((cached_scale, input)) = &*cache
							&& *cached_scale == scale.to_bits()
						{
							Arc::clone(input)
						} else {
							let input = Arc::new(render(node, &full, scale, Vec2::ZERO, *current)?);
							*cache = Some((scale.to_bits(), Arc::clone(&input)));
							input
						}
					};
					crop(&input, &full, &grid)?
				} else {
					render(node, &grid, scale, Vec2::ZERO, *current)?
				}
			},
			Content::Noise(_) => return None,
		};
		Some(DeferredPixels::from_premul(pixels.width, pixels.height, pixels.data, grid.placement))
	}
}

fn render(
	node: &Node,
	grid: &DeferredGrid,
	scale: f32,
	offset: Vec2,
	current: Rgb8,
) -> Option<Pixels> {
	let [width, height] = grid.size;
	let count = (width as usize).checked_mul(height as usize)?;
	let mut data = Vec::new();
	data.try_reserve_exact(count).ok()?;
	data.resize(count, PremulRgba8::default());
	let transform =
		Affine2::from_scale_angle_translation(Vec2::splat(scale), 0.0, offset * scale - grid.origin);
	draw_node(node, Space::Parent, transform, current, &mut Canvas {
		width,
		height,
		pixels: &mut data,
	});
	Some(Pixels { width, height, data })
}

fn crop(input: &Pixels, full: &DeferredGrid, grid: &DeferredGrid) -> Option<Pixels> {
	let [width, height] = grid.size;
	let [x, y] = (grid.origin - full.origin).to_array().map(|n| n as usize);
	let mut data = Vec::new();
	let count = (width as usize).checked_mul(height as usize)?;
	data.try_reserve_exact(count).ok()?;
	for row in input
		.data
		.chunks_exact(input.width as usize)
		.skip(y)
		.take(height as usize)
	{
		data.extend_from_slice(&row[x..x + width as usize]);
	}
	Some(Pixels { width, height, data })
}
