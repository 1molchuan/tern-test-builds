//! Parsed SVG display lists. Ordinary paths, clips, masks and pattern tiles
//! stay vector until the renderer chooses its final device scale. Only embedded
//! raster images and isolated filter/blend effects produce uploaded pixels;
//! the noise idiom ([`Turbulence`]) is drawn on the GPU at that scale.
//!
//! Filter islands retain their parsed nodes, not an intrinsic-size bitmap.
//! `resvg` has no output-region/dependency API: an island's full filter input
//! must be rendered before its visible output can be cropped for upload.

use std::sync::{
	Arc, OnceLock,
	atomic::{AtomicU64, Ordering},
};

use glam::{Affine2, Vec2};
use stencil_color::Rgba;

use crate::{
	BlendMode, FillRule, Filter, Layer, LineCap, LineJoin, Paint, Path, PathBuilder, Rect, Scene,
	Stop, StrokeStyle,
};

mod turbulence;

pub use turbulence::Turbulence;

/// An SVG gradient in path-local coordinates, including its focal circle and
/// spread method. Constructed while converting a parsed [`Svg`].
#[derive(Clone, Debug, PartialEq)]
pub struct SvgGradient {
	pub(crate) transform: Affine2,
	pub(crate) geometry:  [f32; 4],
	pub(crate) focus:     [f32; 4],
	pub(crate) radial:    bool,
	pub(crate) spread:    u8,
	pub(crate) stops:     Arc<[Stop]>,
}

/// A parsed SVG converted once into immutable retained drawing operations.
///
/// Construction needs no GPU context and the result can be shared across
/// threads. Raster export remains the responsibility of the image crate.
#[derive(Debug)]
pub struct Svg {
	size: [f32; 2],
	root: Group,
}

impl Svg {
	/// Converts an already parsed tree, including flattened text and uses.
	pub fn new(tree: Arc<usvg::Tree>) -> Self {
		let size = [tree.size().width(), tree.size().height()];
		let root = if let Some(noise) = Turbulence::detect(&tree) {
			Group {
				transform: Affine2::IDENTITY,
				bounds:    Rect::new(0.0, 0.0, size[0], size[1]),
				opacity:   1.0,
				isolate:   false,
				children:  vec![Op::Raster(Arc::new(DeferredSvg::noise(&tree, noise)))],
				clip:      None,
				mask:      None,
			}
		} else {
			Group::new(tree.root(), false)
		};
		Self { size, root }
	}

	/// The intrinsic SVG canvas size in user units.
	pub const fn size(&self) -> [f32; 2] {
		self.size
	}

	/// Stretches the intrinsic canvas into `rect`, without parsing or
	/// rasterizing ordinary geometry. A tint replaces ordinary path paint,
	/// preserving fill/stroke opacity; effect islands and images keep colors.
	pub fn draw(&self, scene: &mut Scene, rect: Rect, tint: Option<&Paint>) {
		if rect.is_empty() {
			return;
		}
		let transform = Affine2::from_translation(Vec2::new(rect.x, rect.y))
			* Affine2::from_scale(Vec2::new(rect.w / self.size[0], rect.h / self.size[1]));
		scene.push_clip(rect, crate::Radii::ZERO);
		self.root.draw(scene, transform, tint, rect);
		scene.pop_clip();
	}
}

#[derive(Debug)]
struct Group {
	transform: Affine2,
	bounds:    Rect,
	opacity:   f32,
	isolate:   bool,
	children:  Vec<Op>,
	clip:      Option<Box<Clip>>,
	mask:      Option<Box<SvgMask>>,
}

#[derive(Debug)]
enum Op {
	Group(Group),
	Path(Box<DrawPath>),
	Raster(Arc<DeferredSvg>),
}

#[derive(Debug)]
struct DrawPath {
	path:         Path,
	bounds:       Rect,
	fill:         Option<(Brush, FillRule)>,
	/// The stroke with its style interned in `path` (`Path::stroke_style`)
	/// once (usvg widths are positive and finite).
	stroke:       Option<(Brush, Arc<tiny_skia::Stroke>, u64)>,
	stroke_first: bool,
}

#[derive(Debug)]
struct Brush {
	paint:   BrushPaint,
	opacity: f32,
}

#[derive(Debug)]
enum BrushPaint {
	Paint(Paint),
	Pattern { root: Group, transform: Affine2, rect: Rect, tile_clip: Path },
}

#[derive(Debug)]
struct Clip {
	transform: Affine2,
	root:      Group,
	parent:    Option<Box<Self>>,
}

#[derive(Debug)]
struct SvgMask {
	root:      Group,
	clip:      Path,
	luminance: bool,
	parent:    Option<Box<Self>>,
}

impl Group {
	fn new(group: &usvg::Group, clip_only: bool) -> Self {
		if !clip_only && (!group.filters().is_empty() || needs_backdrop(group)) {
			return Self {
				transform: Affine2::IDENTITY,
				bounds:    transformed(
					rect(group.layer_bounding_box().to_rect()),
					affine(group.transform()),
				),
				opacity:   1.0,
				isolate:   false,
				children:  vec![Op::Raster(Arc::new(DeferredSvg::effect(group.clone())))],
				clip:      None,
				mask:      None,
			};
		}
		let mut children = Vec::with_capacity(group.children().len());
		for node in group.children() {
			match node {
				usvg::Node::Group(g) => children.push(Op::Group(Self::new(g, clip_only))),
				usvg::Node::Text(t) => children.push(Op::Group(Self::new(t.flattened(), clip_only))),
				usvg::Node::Path(p) if p.is_visible() => {
					children.push(Op::Path(Box::new(DrawPath::new(p, clip_only))));
				},
				usvg::Node::Image(image) if image.is_visible() && !clip_only => match image.kind() {
					usvg::ImageKind::SVG(tree) => {
						let mut root = Self::new(tree.root(), false);
						root.isolate = true;
						children.push(Op::Group(root));
					},
					_ => children.push(Op::Raster(Arc::new(DeferredSvg::image(image.clone())))),
				},
				_ => {},
			}
		}
		Self {
			transform: affine(group.transform()),
			bounds: rect(group.layer_bounding_box().to_rect()),
			opacity: if clip_only {
				1.0
			} else {
				group.opacity().get()
			},
			isolate: !clip_only && group.isolate(),
			children,
			clip: group.clip_path().map(|c| Box::new(Clip::new(c))),
			mask: if clip_only {
				None
			} else {
				group.mask().map(|m| Box::new(SvgMask::new(m)))
			},
		}
	}

	fn draw(&self, scene: &mut Scene, parent: Affine2, tint: Option<&Paint>, viewport: Rect) {
		let transform = parent * self.transform;
		let bounds = transformed(self.bounds, transform).intersect(&viewport);
		if bounds.is_empty() {
			return;
		}
		let layered =
			self.isolate || self.opacity != 1.0 || self.clip.is_some() || self.mask.is_some();
		if layered {
			let mut layer = Layer::new(bounds);
			layer.opacity = self.opacity;
			scene.push_layer(layer);
		}
		for op in &self.children {
			match op {
				Op::Group(g) => g.draw(scene, transform, tint, bounds),
				Op::Path(p) => p.draw(scene, transform, tint, bounds),
				Op::Raster(source) => scene.svg_raster(source, transform),
			}
		}
		if let Some(clip) = &self.clip {
			clip.apply(scene, transform, bounds);
		}
		if let Some(mask) = &self.mask {
			mask.apply(scene, transform, bounds);
		}
		if layered {
			scene.pop_layer();
		}
	}
}

// Non-isolated children can see this group's backdrop. The first isolation
// boundary contains precisely the siblings required by a blend operation.
fn needs_backdrop(group: &usvg::Group) -> bool {
	group.children().iter().any(|node| {
		let child = match node {
			usvg::Node::Group(g) => &**g,
			usvg::Node::Text(t) => t.flattened(),
			_ => return false,
		};
		child.blend_mode() != usvg::BlendMode::Normal
			|| (!child.should_isolate() && needs_backdrop(child))
	})
}

impl DrawPath {
	fn new(path: &usvg::Path, clip_only: bool) -> Self {
		let fill = path.fill().map(|fill| {
			let brush = if clip_only {
				Brush::white()
			} else {
				Brush::new(fill.paint(), fill.opacity().get())
			};
			(brush, match fill.rule() {
				usvg::FillRule::NonZero => FillRule::NonZero,
				usvg::FillRule::EvenOdd => FillRule::EvenOdd,
			})
		});
		let data = Path::from_skia(path.data().clone())
			.with_antialias(path.rendering_mode().use_shape_antialiasing());
		let stroke = if clip_only {
			None
		} else {
			path.stroke().map(|s| {
				let (style, key) = data.stroke_style(&stroke_style(s));
				(Brush::new(s.paint(), s.opacity().get()), style, key)
			})
		};
		Self {
			path: data,
			bounds: rect(path.stroke_bounding_box()),
			fill,
			stroke,
			stroke_first: path.paint_order() == usvg::PaintOrder::StrokeAndFill,
		}
	}

	fn draw(&self, scene: &mut Scene, transform: Affine2, tint: Option<&Paint>, viewport: Rect) {
		if !transformed(self.bounds, transform).intersects(&viewport) {
			return;
		}
		let fill = |scene: &mut Scene| {
			if let Some((brush, rule)) = &self.fill {
				brush.draw(scene, &self.path, self.bounds, *rule, None, transform, tint, viewport);
			}
		};
		let stroke = |scene: &mut Scene| {
			if let Some((brush, style, key)) = &self.stroke {
				brush.draw(
					scene,
					&self.path,
					self.bounds,
					FillRule::NonZero,
					Some((style, *key)),
					transform,
					tint,
					viewport,
				);
			}
		};
		if self.stroke_first {
			stroke(scene);
			fill(scene);
		} else {
			fill(scene);
			stroke(scene);
		}
	}
}

impl Brush {
	const fn white() -> Self {
		Self { paint: BrushPaint::Paint(Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 1.0))), opacity: 1.0 }
	}

	fn new(paint: &usvg::Paint, opacity: f32) -> Self {
		let paint = match paint {
			usvg::Paint::Color(c) => BrushPaint::Paint(Paint::Solid(color(*c, opacity))),
			usvg::Paint::LinearGradient(g) => BrushPaint::Paint(Paint::SvgGradient(Arc::new(
				SvgGradient::new(g, [g.x1(), g.y1(), g.x2(), g.y2()], [0.0; 4], false, opacity),
			))),
			usvg::Paint::RadialGradient(g) => {
				BrushPaint::Paint(Paint::SvgGradient(Arc::new(SvgGradient::new(
					g,
					[g.cx(), g.cy(), g.r().get(), 0.0],
					[g.fx(), g.fy(), g.fr().get(), 0.0],
					true,
					opacity,
				))))
			},
			usvg::Paint::Pattern(p) => {
				let r = rect(p.rect().to_rect());
				BrushPaint::Pattern {
					root:      Group::new(p.root(), false),
					transform: affine(p.transform()),
					rect:      r,
					tile_clip: rect_path(Rect::new(0.0, 0.0, r.w, r.h)),
				}
			},
		};
		Self { paint, opacity }
	}

	#[expect(clippy::too_many_arguments, reason = "one SVG paint's full drawing context")]
	fn draw(
		&self,
		scene: &mut Scene,
		path: &Path,
		bounds: Rect,
		rule: FillRule,
		stroke: Option<(&Arc<tiny_skia::Stroke>, u64)>,
		transform: Affine2,
		tint: Option<&Paint>,
		viewport: Rect,
	) {
		let draw = |scene: &mut Scene, paint: &Paint| {
			if let Some((style, key)) = stroke {
				scene.stroke_path_styled(path, style, key, transform, paint);
			} else {
				scene.fill_path(path, rule, transform, paint);
			}
		};
		if let Some(tint) = tint {
			if self.opacity == 1.0 {
				draw(scene, tint);
			} else {
				let mut layer = Layer::new(transformed(bounds, transform));
				layer.opacity = self.opacity;
				scene.push_layer(layer);
				draw(scene, tint);
				scene.pop_layer();
			}
			return;
		}
		match &self.paint {
			BrushPaint::Paint(paint) => draw(scene, paint),
			BrushPaint::Pattern { root, transform: pattern, rect, tile_clip } => {
				let inverse = pattern.inverse();
				if !inverse.is_finite() {
					return;
				}
				let local_viewport = transformed(viewport, transform.inverse());
				let coverage = transformed(bounds.intersect(&local_viewport), inverse);
				if coverage.is_empty() {
					return;
				}
				let x0 = ((coverage.x - rect.x) / rect.w).floor() as i64;
				let y0 = ((coverage.y - rect.y) / rect.h).floor() as i64;
				let x1 = ((coverage.right() - rect.x) / rect.w).ceil() as i64;
				let y1 = ((coverage.bottom() - rect.y) / rect.h).ceil() as i64;
				let target = transformed(bounds, transform).intersect(&viewport);
				let mut layer = Layer::new(target);
				layer.opacity = self.opacity;
				scene.push_layer(layer);
				for y in y0..y1 {
					for x in x0..x1 {
						let tile = transform
							* *pattern
							* Affine2::from_translation(Vec2::new(
								rect.x + x as f32 * rect.w,
								rect.y + y as f32 * rect.h,
							));
						scene.push_path_clip(tile_clip, FillRule::NonZero, tile);
						root.draw(scene, tile, None, target);
						scene.pop_clip();
					}
				}
				mask_layer(scene, target, false);
				draw(scene, &Paint::Solid(Rgba::new(1.0, 1.0, 1.0, 1.0)));
				scene.pop_layer();
				scene.pop_layer();
			},
		}
	}
}

impl SvgGradient {
	/// Ordered straight-alpha color stops, including the path's paint opacity.
	pub fn stops(&self) -> &[Stop] {
		&self.stops
	}

	/// Relocates this paint within its path-local user coordinate space.
	pub fn translate(&mut self, dx: f32, dy: f32) {
		self.transform = Affine2::from_translation(Vec2::new(dx, dy)) * self.transform;
	}

	fn new(
		base: &usvg::BaseGradient,
		geometry: [f32; 4],
		focus: [f32; 4],
		radial: bool,
		opacity: f32,
	) -> Self {
		Self {
			transform: affine(base.transform()),
			geometry,
			focus,
			radial,
			spread: match base.spread_method() {
				usvg::SpreadMethod::Pad => 0,
				usvg::SpreadMethod::Repeat => 1,
				usvg::SpreadMethod::Reflect => 2,
			},
			stops: base
				.stops()
				.iter()
				.map(|s| Stop {
					offset: s.offset().get(),
					color:  color(s.color(), s.opacity().get() * opacity),
				})
				.collect(),
		}
	}
}

impl Clip {
	fn new(clip: &usvg::ClipPath) -> Self {
		Self {
			transform: affine(clip.transform()),
			root:      Group::new(clip.root(), true),
			parent:    clip.clip_path().map(|c| Box::new(Self::new(c))),
		}
	}

	fn apply(&self, scene: &mut Scene, transform: Affine2, bounds: Rect) {
		mask_layer(scene, bounds, false);
		self
			.root
			.draw(scene, transform * self.transform, None, bounds);
		if let Some(parent) = &self.parent {
			parent.apply(scene, transform, bounds);
		}
		scene.pop_layer();
	}
}

impl SvgMask {
	fn new(mask: &usvg::Mask) -> Self {
		Self {
			root:      Group::new(mask.root(), false),
			clip:      rect_path(rect(mask.rect().to_rect())),
			luminance: mask.kind() == usvg::MaskType::Luminance,
			parent:    mask.mask().map(|m| Box::new(Self::new(m))),
		}
	}

	fn apply(&self, scene: &mut Scene, transform: Affine2, bounds: Rect) {
		mask_layer(scene, bounds, self.luminance);
		scene.push_path_clip(&self.clip, FillRule::NonZero, transform);
		self.root.draw(scene, transform, None, bounds);
		scene.pop_clip();
		if let Some(parent) = &self.parent {
			parent.apply(scene, transform, bounds);
		}
		scene.pop_layer();
	}
}

fn mask_layer(scene: &mut Scene, bounds: Rect, luminance: bool) {
	let mut layer = Layer::new(bounds);
	layer.blend = BlendMode::DestinationIn;
	if luminance {
		layer.filters.push(Filter::LuminanceToAlpha);
	}
	scene.push_layer(layer);
}

fn color(c: usvg::Color, alpha: f32) -> Rgba {
	Rgba::new(c.red as f32 / 255.0, c.green as f32 / 255.0, c.blue as f32 / 255.0, alpha)
}

fn affine(t: tiny_skia::Transform) -> Affine2 {
	Affine2::from_cols_array(&[t.sx, t.ky, t.kx, t.sy, t.tx, t.ty])
}

fn skia(t: Affine2) -> tiny_skia::Transform {
	let a = t.to_cols_array();
	tiny_skia::Transform::from_row(a[0], a[1], a[2], a[3], a[4], a[5])
}

fn rect(r: tiny_skia::Rect) -> Rect {
	Rect::new(r.x(), r.y(), r.width(), r.height())
}

fn transformed(r: Rect, t: Affine2) -> Rect {
	let corners = [
		Vec2::new(r.x, r.y),
		Vec2::new(r.right(), r.y),
		Vec2::new(r.right(), r.bottom()),
		Vec2::new(r.x, r.bottom()),
	];
	let mut min = Vec2::splat(f32::INFINITY);
	let mut max = Vec2::splat(f32::NEG_INFINITY);
	for p in corners {
		let p = t.transform_point2(p);
		min = min.min(p);
		max = max.max(p);
	}
	Rect::new(min.x, min.y, max.x - min.x, max.y - min.y)
}

/// usvg's stroke as gfx's style, matching `usvg::Stroke::to_tiny_skia`.
fn stroke_style(s: &usvg::Stroke) -> StrokeStyle {
	StrokeStyle {
		width:       s.width().get(),
		cap:         match s.linecap() {
			usvg::LineCap::Butt => LineCap::Butt,
			usvg::LineCap::Round => LineCap::Round,
			usvg::LineCap::Square => LineCap::Square,
		},
		join:        match s.linejoin() {
			usvg::LineJoin::Miter => LineJoin::Miter,
			usvg::LineJoin::MiterClip => LineJoin::MiterClip,
			usvg::LineJoin::Round => LineJoin::Round,
			usvg::LineJoin::Bevel => LineJoin::Bevel,
		},
		miter_limit: s.miterlimit().get(),
		dash:        s.dasharray().map(|d| (Arc::from(d), s.dashoffset())),
	}
}

fn rect_path(r: Rect) -> Path {
	let mut p = PathBuilder::new();
	p.move_to(r.x, r.y);
	p.line_to(r.right(), r.y);
	p.line_to(r.right(), r.bottom());
	p.line_to(r.x, r.bottom());
	p.close();
	p.finish().expect("finite nonempty SVG rectangle")
}

static NEXT_RASTER: AtomicU64 = AtomicU64::new(1);

/// The device-pixel grid a raster of a [`DeferredSvg`] covers
/// ([`DeferredSvg::grid`]).
#[derive(Clone, Copy, Debug)]
pub struct Grid {
	/// Device px from the SVG origin to its top-left texel corner.
	pub(crate) origin:    [f32; 2],
	/// Texels.
	pub(crate) size:      [u32; 2],
	/// The same area in user units.
	pub(crate) placement: Rect,
}

/// Renderer-owned deferred pixels for one effect island, embedded image or
/// noise filter.
#[doc(hidden)]
#[derive(Debug)]
pub struct DeferredSvg {
	id:           u64,
	bounds:       Rect,
	node:         usvg::Node,
	turbulence:   Option<Turbulence>,
	image:        Option<OnceLock<Option<tiny_skia::Pixmap>>>,
	effect_cache: parking_lot::Mutex<Option<(u32, Rect, Arc<tiny_skia::Pixmap>)>>,
}

impl DeferredSvg {
	fn effect(group: usvg::Group) -> Self {
		let bounds =
			transformed(rect(group.layer_bounding_box().to_rect()), affine(group.transform()));
		Self {
			id: NEXT_RASTER.fetch_add(1, Ordering::Relaxed),
			bounds,
			node: usvg::Node::Group(Box::new(group)),
			turbulence: None,
			image: None,
			effect_cache: parking_lot::Mutex::new(None),
		}
	}

	fn image(image: Box<usvg::Image>) -> Self {
		let bounds = rect(image.bounding_box());
		Self {
			id: NEXT_RASTER.fetch_add(1, Ordering::Relaxed),
			bounds,
			node: usvg::Node::Image(image),
			turbulence: None,
			image: Some(OnceLock::new()),
			effect_cache: parking_lot::Mutex::new(None),
		}
	}

	fn noise(tree: &usvg::Tree, turbulence: Turbulence) -> Self {
		Self {
			id:           NEXT_RASTER.fetch_add(1, Ordering::Relaxed),
			bounds:       Rect::new(0.0, 0.0, tree.size().width(), tree.size().height()),
			node:         usvg::Node::Group(Box::new(tree.root().clone())),
			turbulence:   Some(turbulence),
			image:        None,
			effect_cache: parking_lot::Mutex::new(None),
		}
	}

	pub(crate) const fn id(&self) -> u64 {
		self.id
	}

	pub(crate) const fn bounds(&self) -> Rect {
		self.bounds
	}

	/// The noise filter the GPU draws this source as, when it is one.
	pub(crate) const fn turbulence(&self) -> Option<&Turbulence> {
		self.turbulence.as_ref()
	}

	/// The device-pixel grid at `scale` covering the source within `clip`
	/// (user units), rounded out; `None` when that is empty or not finite.
	pub(crate) fn grid(&self, scale: f32, clip: Rect) -> Option<Grid> {
		if !scale.is_finite() || scale <= 0.0 {
			return None;
		}
		let visible = self.bounds.intersect(&clip);
		if visible.is_empty() {
			return None;
		}
		let x = (visible.x * scale).floor();
		let y = (visible.y * scale).floor();
		let w = (visible.right() * scale).ceil() - x;
		let h = (visible.bottom() * scale).ceil() - y;
		if !w.is_finite()
			|| !h.is_finite()
			|| w < 1.0
			|| h < 1.0
			|| w > u32::MAX as f32
			|| h > u32::MAX as f32
		{
			return None;
		}
		Some(Grid {
			origin:    [x, y],
			size:      [w as u32, h as u32],
			placement: Rect::new(x / scale, y / scale, w / scale, h / scale),
		})
	}

	fn render(&self, scale: f32, bounds: Rect) -> Option<tiny_skia::Pixmap> {
		let width = (bounds.w * scale).ceil();
		let height = (bounds.h * scale).ceil();
		if !width.is_finite()
			|| !height.is_finite()
			|| width < 1.0
			|| height < 1.0
			|| width > u32::MAX as f32
			|| height > u32::MAX as f32
		{
			return None;
		}
		let mut pixmap = tiny_skia::Pixmap::new(width as u32, height as u32)?;
		let absolute = self.node.abs_layer_bounding_box()?;
		// render_node subtracts the absolute box even though it renders a
		// node's relative transform. Cancel that shift before local placement.
		let transform = Affine2::from_scale(Vec2::splat(scale))
			* Affine2::from_translation(Vec2::new(absolute.x() - bounds.x, absolute.y() - bounds.y));
		resvg::render_node(&self.node, skia(transform), &mut pixmap.as_mut())?;
		Some(pixmap)
	}

	/// Renders the pixels of an effect island or embedded image on the CPU
	/// over [`Self::grid`]; returns them with their placement in user units.
	/// Noise ([`Self::turbulence`]) is drawn on the GPU instead.
	pub(crate) fn rasterize(&self, scale: f32, clip: Rect) -> Option<(tiny_skia::Pixmap, Rect)> {
		let Grid { size: [w, h], placement, .. } = self.grid(scale, clip)?;
		let mut output = tiny_skia::Pixmap::new(w, h)?;
		if let Some(cache) = &self.image {
			let image = cache
				.get_or_init(|| self.render(1.0, self.bounds))
				.as_ref()?;
			let transform = Affine2::from_scale(Vec2::splat(scale))
				* Affine2::from_translation(Vec2::new(
					self.bounds.x - placement.x,
					self.bounds.y - placement.y,
				));
			let quality = match &self.node {
				usvg::Node::Image(image)
					if matches!(
						image.rendering_mode(),
						usvg::ImageRendering::OptimizeSpeed
							| usvg::ImageRendering::Pixelated
							| usvg::ImageRendering::CrispEdges
					) =>
				{
					tiny_skia::FilterQuality::Nearest
				},
				_ => tiny_skia::FilterQuality::Bicubic,
			};
			output.draw_pixmap(
				0,
				0,
				image.as_ref(),
				&tiny_skia::PixmapPaint { quality, ..Default::default() },
				skia(transform),
				None,
			);
		} else {
			// Full filter input is necessary even if only a small output tile
			// is visible (offset/displacement/morphology can read distant pixels).
			let input_bounds = Rect::new(
				(self.bounds.x * scale).floor() / scale,
				(self.bounds.y * scale).floor() / scale,
				(self.bounds.right() * scale).ceil() / scale - (self.bounds.x * scale).floor() / scale,
				(self.bounds.bottom() * scale).ceil() / scale - (self.bounds.y * scale).floor() / scale,
			);
			let input = {
				let mut cache = self.effect_cache.lock();
				if let Some((cached_scale, cached_bounds, pixels)) = cache.as_ref()
					&& *cached_scale == scale.to_bits()
					&& *cached_bounds == input_bounds
				{
					pixels.clone()
				} else {
					let pixels = Arc::new(self.render(scale, input_bounds)?);
					*cache = Some((scale.to_bits(), input_bounds, pixels.clone()));
					pixels
				}
			};
			output.draw_pixmap(
				((input_bounds.x - placement.x) * scale).round() as i32,
				((input_bounds.y - placement.y) * scale).round() as i32,
				input.as_ref().as_ref(),
				&tiny_skia::PixmapPaint::default(),
				tiny_skia::Transform::identity(),
				None,
			);
		}
		Some((output, placement))
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn parsed(source: &str) -> Svg {
		Svg::new(Arc::new(usvg::Tree::from_str(source, &usvg::Options::default()).unwrap()))
	}

	#[test]
	fn geometry_masks_patterns_and_clips_remain_vector() {
		let svg = parsed(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><pattern id="p" width="4" height="4" patternUnits="userSpaceOnUse"><path d="M0 0H3V4H0Z"/></pattern><clipPath id="c"><circle cx="20" cy="20" r="18"/></clipPath><mask id="m"><rect width="40" height="40" fill="white"/></mask></defs><g clip-path="url(#c)" mask="url(#m)"><path d="M0 0H40V40H0Z" fill="url(#p)"/></g></svg>"#,
		);
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(0.0, 0.0, 400.0, 400.0), None);
		assert!(!scene.is_empty());
		assert_eq!(scene.image_dependencies().count(), 0);
		assert!(
			!scene
				.cmds
				.iter()
				.any(|c| matches!(c, crate::scene::Cmd::SvgRaster { .. }))
		);
	}

	#[test]
	fn pattern_tiles_are_culled_to_the_svg_viewport() {
		let svg = parsed(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><defs><pattern id="p" width="1" height="1" patternUnits="userSpaceOnUse"><path d="M0 0H1V1H0Z"/></pattern></defs><path fill="url(#p)" d="M0 0H100000V100000H0Z"/></svg>"#,
		);
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(5.0, 5.0, 100.0, 100.0), None);
		assert!(matches!(scene.cmds.first(), Some(crate::scene::Cmd::PushClip(_, _))));
		assert!(matches!(scene.cmds.last(), Some(crate::scene::Cmd::PopClip)));
		assert!(scene.cmds.len() < 1000, "off-canvas pattern tiles must not be recorded");
	}

	#[test]
	fn filter_island_does_not_capture_sibling_geometry() {
		let svg = parsed(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs><path d="M0 0H10V10H0Z"/><g filter="url(#f)"><path d="M20 20H30V30H20Z"/></g></svg>"#,
		);
		assert!(svg.root.children.iter().any(|op| matches!(op, Op::Path(_))));
		assert!(svg.root.children.iter().any(
			|op| matches!(op, Op::Group(g) if g.children.iter().any(|op| matches!(op, Op::Raster(_))))
		));
	}

	#[test]
	fn effect_raster_keeps_local_transform_and_crops_output() {
		let tree = usvg::Tree::from_str(r#"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="80"><defs><filter id="f"><feGaussianBlur stdDeviation="1"/></filter></defs><g transform="translate(20 10)" filter="url(#f)"><path fill="red" d="M0 0H20V20H0Z"/></g></svg>"#, &usvg::Options::default()).unwrap();
		let usvg::Node::Group(group) = &tree.root().children()[0] else {
			panic!("filtered group");
		};
		let source = DeferredSvg::effect((**group).clone());
		let (pixels, placement) = source
			.rasterize(2.0, Rect::new(22.0, 12.0, 4.0, 4.0))
			.unwrap();
		assert_eq!((pixels.width(), pixels.height()), (8, 8));
		assert_eq!(placement, Rect::new(22.0, 12.0, 4.0, 4.0));
		assert!(
			pixels
				.pixels()
				.iter()
				.all(|p| p.red() > 200 && p.alpha() > 200)
		);
	}
}
