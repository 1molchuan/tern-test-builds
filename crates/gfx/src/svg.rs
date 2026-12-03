//! Parsed SVG display lists. Ordinary paths, clips, masks and pattern tiles
//! stay vector until the renderer chooses its final device scale. Only embedded
//! raster images and isolated filter/blend effects produce uploaded pixels;
//! the noise idiom ([`Turbulence`]) is drawn on the GPU at that scale.
//!
//! Filter islands retain their parsed nodes, not an intrinsic-size bitmap.
//! `resvg` has no output-region/dependency API: an island's full filter input
//! must be rendered before its visible output can be cropped for upload.

use std::{
	ops::Range,
	sync::{
		Arc, OnceLock,
		atomic::{AtomicU64, Ordering},
	},
};

use stencil_color::Rgba;
use stencil_math::{Affine2, Size, Vec2};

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
	size:   Size,
	root:   Group,
	/// Its shapes ([`Self::shapes`]).
	shapes: u32,
	/// `root` as one list, drawn in its place while every shape is whole.
	flat:   Option<Flat>,
}

impl Svg {
	/// Converts an already parsed tree, including flattened text and uses.
	pub fn new(tree: Arc<usvg::Tree>) -> Self {
		let size = Size::new(tree.size().width(), tree.size().height());
		let mut shapes = 0;
		let root = if let Some(noise) = Turbulence::detect(&tree) {
			Group {
				transform: Affine2::IDENTITY,
				bounds:    Rect::from_origin_size(Vec2::ZERO, size),
				opacity:   1.0,
				isolate:   false,
				children:  vec![Op::Raster(
					Arc::new(DeferredSvg::noise(&tree, noise)),
					next_shape(&mut shapes),
				)],
				clip:      None,
				mask:      None,
				shapes:    0..shapes,
				whole:     None,
			}
		} else {
			Group::new(tree.root(), false, &mut shapes)
		};
		let flat = Flat::new(&root, size);
		Self { size, root, shapes, flat }
	}

	/// The intrinsic SVG canvas size in user units.
	pub const fn size(&self) -> Size {
		self.size
	}

	/// How many shapes [`Self::draw_revealed`] draws one after another: its
	/// paths, texts, images and filtered groups, in paint order.
	pub const fn shapes(&self) -> usize {
		self.shapes as usize
	}

	/// Stretches the intrinsic canvas into `rect`, without parsing or
	/// rasterizing ordinary geometry. A tint replaces ordinary path paint,
	/// preserving fill/stroke opacity; effect islands and images keep colors.
	pub fn draw(&self, scene: &mut Scene, rect: Rect, tint: Option<&Paint>) {
		self.paint(scene, rect, tint, SvgReveal::ALL);
	}

	/// [`Self::draw`] untinted, as far as `reveal` has drawn it: a streamed
	/// figure drawn on shape by shape.
	pub fn draw_revealed(&self, scene: &mut Scene, rect: Rect, reveal: SvgReveal) {
		self.paint(scene, rect, None, reveal);
	}

	fn paint(&self, scene: &mut Scene, rect: Rect, tint: Option<&Paint>, reveal: SvgReveal) {
		if rect.is_empty() {
			return;
		}
		let transform = Affine2::from_translation(rect.origin())
			* Affine2::from_scale(Vec2::from(rect.size() / self.size));
		scene.push_clip(rect, crate::Radii::ZERO);
		match &self.flat {
			// Past its last shape a reveal draws every one of them whole.
			Some(flat) if reveal.drawn > self.shapes as usize => {
				flat.draw(scene, transform, tint);
			},
			_ => self.root.draw(scene, transform, tint, rect, reveal),
		}
		scene.pop_clip();
	}
}

/// How far [`Svg::draw_revealed`] has drawn an SVG, shape by shape in paint
/// order ([`Svg::shapes`]): the first `drawn` whole, the next `progress` of
/// the way, the rest not at all.
///
/// A shape part of the way is drawn as a pen draws it: its outline traced
/// from its start, any fill under it fading in; a fill alone wiped in along
/// its longer side, left to right or bottom to top on screen; text wiped in
/// along its baseline; images and filtered groups fading in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SvgReveal {
	/// Shapes drawn whole.
	pub drawn:    usize,
	/// How far the next shape is drawn: 0 not at all, 1 whole.
	pub progress: f32,
}

impl SvgReveal {
	/// Every shape drawn whole.
	pub const ALL: Self = Self { drawn: usize::MAX, progress: 0.0 };

	/// How far shape `shape` is drawn, 0–1.
	fn part(self, shape: u32) -> f32 {
		match (shape as usize).cmp(&self.drawn) {
			std::cmp::Ordering::Less => 1.0,
			std::cmp::Ordering::Equal => self.progress.clamp(0.0, 1.0),
			std::cmp::Ordering::Greater => 0.0,
		}
	}
}

/// The next shape number of a drawing being converted, counted in `shapes`.
const fn next_shape(shapes: &mut u32) -> u32 {
	*shapes += 1;
	*shapes - 1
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
	/// The shapes in its subtree ([`SvgReveal`]). Clips, masks and patterns
	/// number their own and draw whole with whatever uses them.
	shapes:    Range<u32>,
	/// How it draws part of the way when its subtree is one shape.
	whole:     Option<Whole>,
}

/// How a group that is one shape draws part of the way.
#[derive(Clone, Copy, Debug)]
enum Whole {
	/// Wiped in along its local x axis (text, along its baseline).
	Wipe,
	/// Faded in (an embedded SVG document).
	Fade,
}

#[derive(Debug)]
enum Op {
	Group(Group),
	Path(Box<DrawPath>),
	/// Pixels (an image, a filtered group, noise) and their shape.
	Raster(Arc<DeferredSvg>, u32),
}

#[derive(Debug)]
struct DrawPath {
	path:         Path,
	bounds:       Rect,
	/// Its shape ([`SvgReveal`]).
	shape:        u32,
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
	/// Converts `group`, numbering its shapes on from `shapes`.
	fn new(group: &usvg::Group, clip_only: bool, shapes: &mut u32) -> Self {
		let first = *shapes;
		if !clip_only && (!group.filters().is_empty() || needs_backdrop(group)) {
			let source = Arc::new(DeferredSvg::effect(group.clone()));
			return Self {
				transform: Affine2::IDENTITY,
				bounds:    transformed(
					rect(group.layer_bounding_box().to_rect()),
					affine(group.transform()),
				),
				opacity:   1.0,
				isolate:   false,
				children:  vec![Op::Raster(source, next_shape(shapes))],
				clip:      None,
				mask:      None,
				shapes:    first..*shapes,
				whole:     None,
			};
		}
		let mut children = Vec::with_capacity(group.children().len());
		for node in group.children() {
			match node {
				usvg::Node::Group(g) => children.push(Op::Group(Self::new(g, clip_only, shapes))),
				usvg::Node::Text(t) => {
					let text = Self::one(t.flattened(), clip_only, Whole::Wipe, shapes);
					children.push(Op::Group(text));
				},
				usvg::Node::Path(p) if p.is_visible() => {
					let path = DrawPath::new(p, clip_only, next_shape(shapes));
					children.push(Op::Path(Box::new(path)));
				},
				usvg::Node::Image(image) if image.is_visible() && !clip_only => match image.kind() {
					usvg::ImageKind::SVG(tree) => {
						let mut root = Self::one(tree.root(), false, Whole::Fade, shapes);
						root.isolate = true;
						children.push(Op::Group(root));
					},
					_ => children.push(Op::Raster(
						Arc::new(DeferredSvg::image(image.clone())),
						next_shape(shapes),
					)),
				},
				_ => {},
			}
		}
		let mut converted = Self {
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
			shapes: first..*shapes,
			whole: None,
		};
		converted.fold_opacity();
		converted
	}

	/// Hands a group opacity that covers a single fill or stroke to that
	/// brush and leaves the group plain: one primitive under a layer of some
	/// opacity shows as the primitive drawn at that opacity, as nothing else
	/// in the layer overlaps it. A fill with a stroke, several shapes, a
	/// clip or a mask keep the layer.
	fn fold_opacity(&mut self) {
		if self.opacity == 1.0 || self.clip.is_some() || self.mask.is_some() {
			return;
		}
		let opacity = self.opacity;
		let Some(brush) = self.only_brush() else {
			return;
		};
		brush.fade(opacity);
		self.opacity = 1.0;
		self.isolate = false;
	}

	/// The brush of the single fill or stroke that is all this group draws,
	/// through plain groups around it; `None` for anything more, for a
	/// pattern and for a clip, mask or layer on the way.
	fn only_brush(&mut self) -> Option<&mut Brush> {
		let [op] = self.children.as_mut_slice() else {
			return None;
		};
		match op {
			Op::Path(path) => {
				let ((Some((brush, _)), None) | (None, Some((brush, ..)))) =
					(&mut path.fill, &mut path.stroke)
				else {
					return None;
				};
				matches!(brush.paint, BrushPaint::Paint(Paint::Solid(_) | Paint::SvgGradient(_)))
					.then_some(brush)
			},
			Op::Group(group)
				if group.clip.is_none()
					&& group.mask.is_none()
					&& !group.isolate
					&& group.opacity == 1.0 =>
			{
				group.only_brush()
			},
			_ => None,
		}
	}

	/// Converts `group` as the one shape next in `shapes`, drawn part of the
	/// way as `whole` says.
	fn one(group: &usvg::Group, clip_only: bool, whole: Whole, shapes: &mut u32) -> Self {
		let mut one = Self::new(group, clip_only, &mut 0);
		let shape = next_shape(shapes);
		one.shapes = shape..shape + 1;
		one.whole = Some(whole);
		one
	}

	fn draw(
		&self,
		scene: &mut Scene,
		parent: Affine2,
		tint: Option<&Paint>,
		viewport: Rect,
		reveal: SvgReveal,
	) {
		if reveal.part(self.shapes.start) == 0.0 {
			return;
		}
		let transform = parent * self.transform;
		let bounds = transformed(self.bounds, transform).intersect(&viewport);
		if bounds.is_empty() {
			return;
		}
		// A group that is one shape draws itself part of the way around
		// whole content; any other hands the reveal on to its shapes, all
		// whole once every one of them is.
		let partway = self
			.whole
			.map(|whole| (whole, reveal.part(self.shapes.start)))
			.filter(|&(_, part)| part < 1.0);
		let reveal = if self.whole.is_some() || self.shapes.end as usize <= reveal.drawn {
			SvgReveal::ALL
		} else {
			reveal
		};
		let layered =
			self.isolate || self.opacity != 1.0 || self.clip.is_some() || self.mask.is_some();
		if layered {
			let mut layer = Layer::new(bounds);
			layer.opacity = self.opacity;
			scene.push_layer(layer);
		}
		let partway = match partway {
			Some((Whole::Wipe, part)) => wipe(self.bounds, part, true, true).map(|clip| {
				scene.push_path_clip(&clip, FillRule::NonZero, transform);
				Whole::Wipe
			}),
			Some((Whole::Fade, part)) => {
				let mut layer = Layer::new(bounds);
				layer.opacity = part;
				scene.push_layer(layer);
				Some(Whole::Fade)
			},
			None => None,
		};
		for op in &self.children {
			match op {
				Op::Group(g) => g.draw(scene, transform, tint, bounds, reveal),
				Op::Path(p) => p.draw(scene, transform, tint, bounds, reveal.part(p.shape)),
				Op::Raster(source, shape) => {
					let part = reveal.part(*shape);
					if part >= 1.0 {
						scene.svg_raster(source, transform);
					} else if part > 0.0 {
						let mut layer = Layer::new(transformed(source.bounds(), transform));
						layer.opacity = part;
						scene.push_layer(layer);
						scene.svg_raster(source, transform);
						scene.pop_layer();
					}
				},
			}
		}
		match partway {
			Some(Whole::Wipe) => scene.pop_clip(),
			Some(Whole::Fade) => scene.pop_layer(),
			None => {},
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
	fn new(path: &usvg::Path, clip_only: bool, shape: u32) -> Self {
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
			shape,
			fill,
			stroke,
			stroke_first: path.paint_order() == usvg::PaintOrder::StrokeAndFill,
		}
	}

	/// Draws it `part` (0–1) of the way ([`SvgReveal`]).
	fn draw(
		&self,
		scene: &mut Scene,
		transform: Affine2,
		tint: Option<&Paint>,
		viewport: Rect,
		part: f32,
	) {
		if part <= 0.0 || !transformed(self.bounds, transform).intersects(&viewport) {
			return;
		}
		let whole = part >= 1.0;
		let fill = |scene: &mut Scene| {
			let Some((brush, rule)) = &self.fill else {
				return;
			};
			let draw = |scene: &mut Scene| {
				brush.draw(scene, &self.path, self.bounds, *rule, None, transform, tint, viewport);
			};
			if whole {
				draw(scene);
			} else if self.stroke.is_some() {
				// Under an outline being traced: fading in.
				let mut layer = Layer::new(transformed(self.bounds, transform).intersect(&viewport));
				layer.opacity = part;
				scene.push_layer(layer);
				draw(scene);
				scene.pop_layer();
			} else {
				let (along_x, forward) = wipe_direction(self.bounds, transform);
				if let Some(clip) = wipe(self.bounds, part, along_x, forward) {
					scene.push_path_clip(&clip, FillRule::NonZero, transform);
					draw(scene);
					scene.pop_clip();
				}
			}
		};
		let stroke = |scene: &mut Scene| {
			let Some((brush, style, key)) = &self.stroke else {
				return;
			};
			let traced;
			let path = if whole {
				&self.path
			} else {
				let Some(trimmed) = self.path.trimmed(part) else {
					return;
				};
				traced = trimmed;
				&traced
			};
			brush.draw(
				scene,
				path,
				self.bounds,
				FillRule::NonZero,
				Some((style, *key)),
				transform,
				tint,
				viewport,
			);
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
					root:      Group::new(p.root(), false, &mut 0),
					transform: affine(p.transform()),
					rect:      r,
					tile_clip: rect_path(Rect::from_origin_size(Vec2::ZERO, r.size())),
				}
			},
		};
		Self { paint, opacity }
	}

	/// Multiplies its opacity by `opacity`, in its own paint and for a tint
	/// alike ([`Group::fold_opacity`]).
	fn fade(&mut self, opacity: f32) {
		self.opacity *= opacity;
		if let BrushPaint::Paint(paint) = &mut self.paint
			&& let Some(folded) = faded(paint, opacity)
		{
			*paint = folded;
		}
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
			ink(scene, path, rule, stroke, transform, paint);
		};
		if let Some(tint) = tint {
			ink_tinted(scene, path, bounds, rule, stroke, transform, self.opacity, tint);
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
							* Affine2::from_translation(
								rect.origin() + Vec2::from(rect.size()) * Vec2::new(x as f32, y as f32),
							);
						scene.push_path_clip(tile_clip, FillRule::NonZero, tile);
						root.draw(scene, tile, None, target, SvgReveal::ALL);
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

/// Fills `path` by `rule` with `paint`, or strokes it with its interned
/// `stroke`.
fn ink(
	scene: &mut Scene,
	path: &Path,
	rule: FillRule,
	stroke: Option<(&Arc<tiny_skia::Stroke>, u64)>,
	transform: Affine2,
	paint: &Paint,
) {
	if let Some((style, key)) = stroke {
		scene.stroke_path_styled(path, style, key, transform, paint);
	} else {
		scene.fill_path(path, rule, transform, paint);
	}
}

/// Multiplies the alpha of every stop by `opacity`.
fn fade_stops(stops: &mut [Stop], opacity: f32) {
	for stop in stops {
		stop.color = stop.color.fade(opacity);
	}
}

/// `paint` with its alpha multiplied by `opacity`, when its kind carries
/// one: what a layer of that opacity shows of a single fill or stroke in
/// `paint`. `None` for a mesh and for a custom paint.
fn faded(paint: &Paint, opacity: f32) -> Option<Paint> {
	match paint {
		Paint::Solid(c) => Some(Paint::Solid(c.fade(opacity))),
		Paint::Linear(gradient) => {
			let mut gradient = gradient.clone();
			fade_stops(&mut gradient.stops, opacity);
			Some(Paint::Linear(gradient))
		},
		Paint::Radial(gradient) => {
			let mut gradient = gradient.clone();
			fade_stops(&mut gradient.stops, opacity);
			Some(Paint::Radial(gradient))
		},
		Paint::Conic(gradient) => {
			let mut gradient = gradient.clone();
			fade_stops(&mut gradient.stops, opacity);
			Some(Paint::Conic(gradient))
		},
		Paint::SvgGradient(gradient) => Some(Paint::SvgGradient(Arc::new(gradient.faded(opacity)))),
		Paint::Mesh(_) | Paint::Custom { .. } => None,
	}
}

/// [`ink`] with `tint` in place of a brush of `opacity`: the tint at that
/// opacity ([`faded`]: one fill or stroke, so no layer is needed), or under
/// a layer of it over the path's local `bounds` when the tint's kind
/// carries no alpha.
#[expect(clippy::too_many_arguments, reason = "one SVG paint's full drawing context")]
fn ink_tinted(
	scene: &mut Scene,
	path: &Path,
	bounds: Rect,
	rule: FillRule,
	stroke: Option<(&Arc<tiny_skia::Stroke>, u64)>,
	transform: Affine2,
	opacity: f32,
	tint: &Paint,
) {
	if opacity == 1.0 {
		ink(scene, path, rule, stroke, transform, tint);
	} else if let Some(tint) = faded(tint, opacity) {
		ink(scene, path, rule, stroke, transform, &tint);
	} else {
		let mut layer = Layer::new(transformed(bounds, transform));
		layer.opacity = opacity;
		scene.push_layer(layer);
		ink(scene, path, rule, stroke, transform, tint);
		scene.pop_layer();
	}
}

/// A drawing resolved into one contiguous list in paint order: what
/// [`Group::draw`] records with every shape whole, with each group's
/// transform composed, its viewport narrowed and every cull decided once,
/// in the drawing's canvas space. Drawing it maps each op through the box
/// transform and pushes it: no group to enter, no bounds to test and no
/// pointer to chase (an icon is one to three ops in one allocation).
///
/// The commands are the tree's in kind and order. Transforms and layer
/// bounds may differ from the tree's in their last bits, being composed in
/// another order, and a shape lying exactly on a viewport edge may be
/// culled by one and not the other (it covers no pixel either way).
///
/// It holds group layers, paths in plain paints and rasters. A drawing with
/// a clip, a mask or a pattern has none ([`Self::new`]) and draws from its
/// tree, as does any partial [`SvgReveal`]. Built with the tree for its
/// canvas size, neither of which changes afterwards, so nothing invalidates
/// it.
#[derive(Debug)]
struct Flat {
	ops:    Vec<FlatOp>,
	/// The paints [`FlatPath::paint`] indexes.
	paints: Vec<Paint>,
}

#[derive(Debug)]
enum FlatOp {
	/// Opens a group's layer over `bounds` in canvas space, closed by the
	/// matching [`Self::PopLayer`].
	PushLayer {
		bounds:  Rect,
		opacity: f32,
	},
	PopLayer,
	Path(FlatPath),
	/// Pixels and their space's transform to canvas space.
	Raster(Arc<DeferredSvg>, Affine2),
}

/// One fill or stroke of a path; a path with both is two, in paint order.
#[derive(Debug)]
struct FlatPath {
	path:      Path,
	/// The path's space to canvas space.
	transform: Affine2,
	/// The path's bounds in its own space.
	bounds:    Rect,
	/// The interned stroke; `None` fills by `rule`.
	stroke:    Option<(Arc<tiny_skia::Stroke>, u64)>,
	rule:      FillRule,
	/// The brush's opacity, which a tint draws at.
	opacity:   f32,
	/// The brush's own paint, drawn untinted.
	paint:     u32,
}

impl Flat {
	/// How far back [`Self::paint`] looks for an equal paint: a drawing's
	/// neighboring shapes mostly share a fill and a stroke.
	const RECENT_PAINTS: usize = 4;

	/// `root` of a drawing whose canvas is `size` as a list; `None` when a
	/// group it draws clips or masks, a brush it draws is a pattern or its
	/// paints outgrow 32-bit indices.
	fn new(root: &Group, size: Size) -> Option<Self> {
		let mut flat = Self { ops: Vec::new(), paints: Vec::new() };
		flat.group(root, Affine2::IDENTITY, Rect::from_origin_size(Vec2::ZERO, size))?;
		flat.ops.shrink_to_fit();
		flat.paints.shrink_to_fit();
		Some(flat)
	}

	/// Appends `group`, whose parent's space `parent` takes to canvas space,
	/// unless it lies outside `viewport` (canvas space).
	fn group(&mut self, group: &Group, parent: Affine2, viewport: Rect) -> Option<()> {
		if group.clip.is_some() || group.mask.is_some() {
			return None;
		}
		let transform = parent * group.transform;
		let bounds = transformed(group.bounds, transform).intersect(&viewport);
		if bounds.is_empty() {
			return Some(());
		}
		let layered = group.isolate || group.opacity != 1.0;
		if layered {
			self
				.ops
				.push(FlatOp::PushLayer { bounds, opacity: group.opacity });
		}
		for op in &group.children {
			match op {
				Op::Group(g) => self.group(g, transform, bounds)?,
				Op::Path(p) => self.path(p, transform, bounds)?,
				Op::Raster(source, _) => {
					self.ops.push(FlatOp::Raster(Arc::clone(source), transform));
				},
			}
		}
		if layered {
			self.ops.push(FlatOp::PopLayer);
		}
		Some(())
	}

	/// Appends `path`'s fill and stroke in its paint order, unless it lies
	/// outside `viewport`; `transform` takes its space to canvas space.
	fn path(&mut self, path: &DrawPath, transform: Affine2, viewport: Rect) -> Option<()> {
		if !transformed(path.bounds, transform).intersects(&viewport) {
			return Some(());
		}
		let fill = path.fill.as_ref().map(|(brush, rule)| (brush, *rule, None));
		let stroke = path
			.stroke
			.as_ref()
			.map(|(brush, style, key)| (brush, FillRule::NonZero, Some((Arc::clone(style), *key))));
		let order = if path.stroke_first {
			[stroke, fill]
		} else {
			[fill, stroke]
		};
		for (brush, rule, stroke) in order.into_iter().flatten() {
			let BrushPaint::Paint(paint) = &brush.paint else {
				return None;
			};
			let paint = self.paint(paint)?;
			self.ops.push(FlatOp::Path(FlatPath {
				path: path.path.clone(),
				transform,
				bounds: path.bounds,
				stroke,
				rule,
				opacity: brush.opacity,
				paint,
			}));
		}
		Some(())
	}

	/// The index of `paint` in `paints`, shared with an equal recent one.
	fn paint(&mut self, paint: &Paint) -> Option<u32> {
		let recent = self.paints.len().saturating_sub(Self::RECENT_PAINTS);
		let at = if let Some(at) = self.paints[recent..].iter().position(|p| p == paint) {
			recent + at
		} else {
			self.paints.push(paint.clone());
			self.paints.len() - 1
		};
		u32::try_from(at).ok()
	}

	/// Draws the list, `canvas` taking the drawing's canvas space to the
	/// scene's.
	fn draw(&self, scene: &mut Scene, canvas: Affine2, tint: Option<&Paint>) {
		for op in &self.ops {
			match op {
				FlatOp::PushLayer { bounds, opacity } => {
					let mut layer = Layer::new(transformed(*bounds, canvas));
					layer.opacity = *opacity;
					scene.push_layer(layer);
				},
				FlatOp::PopLayer => scene.pop_layer(),
				FlatOp::Path(p) => {
					let transform = canvas * p.transform;
					let stroke = p.stroke.as_ref().map(|(style, key)| (style, *key));
					if let Some(tint) = tint {
						ink_tinted(scene, &p.path, p.bounds, p.rule, stroke, transform, p.opacity, tint);
					} else {
						let paint = &self.paints[p.paint as usize];
						ink(scene, &p.path, p.rule, stroke, transform, paint);
					}
				},
				FlatOp::Raster(source, local) => scene.svg_raster(source, canvas * *local),
			}
		}
	}
}

impl SvgGradient {
	/// Ordered straight-alpha color stops, including the path's paint opacity.
	pub fn stops(&self) -> &[Stop] {
		&self.stops
	}

	/// This gradient with the alpha of every stop multiplied by `opacity`.
	fn faded(&self, opacity: f32) -> Self {
		let stops = self
			.stops
			.iter()
			.map(|&stop| Stop { color: stop.color.fade(opacity), ..stop })
			.collect();
		Self { stops, ..self.clone() }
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
			root:      Group::new(clip.root(), true, &mut 0),
			parent:    clip.clip_path().map(|c| Box::new(Self::new(c))),
		}
	}

	fn apply(&self, scene: &mut Scene, transform: Affine2, bounds: Rect) {
		mask_layer(scene, bounds, false);
		self
			.root
			.draw(scene, transform * self.transform, None, bounds, SvgReveal::ALL);
		if let Some(parent) = &self.parent {
			parent.apply(scene, transform, bounds);
		}
		scene.pop_layer();
	}
}

impl SvgMask {
	fn new(mask: &usvg::Mask) -> Self {
		Self {
			root:      Group::new(mask.root(), false, &mut 0),
			clip:      rect_path(rect(mask.rect().to_rect())),
			luminance: mask.kind() == usvg::MaskType::Luminance,
			parent:    mask.mask().map(|m| Box::new(Self::new(m))),
		}
	}

	fn apply(&self, scene: &mut Scene, transform: Affine2, bounds: Rect) {
		mask_layer(scene, bounds, self.luminance);
		scene.push_path_clip(&self.clip, FillRule::NonZero, transform);
		self
			.root
			.draw(scene, transform, None, bounds, SvgReveal::ALL);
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

const fn affine(t: tiny_skia::Transform) -> Affine2 {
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
	let corners = r.corners();
	let mut min = Vec2::splat(f32::INFINITY);
	let mut max = Vec2::splat(f32::NEG_INFINITY);
	for p in corners {
		let p = t.transform_point2(p);
		min = min.min(p);
		max = max.max(p);
	}
	Rect::from_corners(min, max)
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

/// What a wipe `part` (0–1) of the way across local `bounds` has uncovered,
/// along local x (`along_x`) or y, toward larger coordinates (`forward`) or
/// smaller: a clip reaching well past `bounds` on every other side, so no
/// edge pixel is cut. `None` for empty or infinite bounds.
fn wipe(bounds: Rect, part: f32, along_x: bool, forward: bool) -> Option<Path> {
	let pad = bounds.w.max(bounds.h).max(1.0);
	let [mut x0, mut y0, mut x1, mut y1] =
		[bounds.x - pad, bounds.y - pad, bounds.right() + pad, bounds.bottom() + pad];
	let (from, length) = if along_x {
		(bounds.x, bounds.w)
	} else {
		(bounds.y, bounds.h)
	};
	let edge = from + length * if forward { part } else { 1.0 - part };
	match (along_x, forward) {
		(true, true) => x1 = edge,
		(true, false) => x0 = edge,
		(false, true) => y1 = edge,
		(false, false) => y0 = edge,
	}
	let mut p = PathBuilder::new();
	p.move_to(x0, y0);
	p.line_to(x1, y0);
	p.line_to(x1, y1);
	p.line_to(x0, y1);
	p.close();
	p.finish()
}

/// How a fill alone wipes in across local `bounds` drawn through
/// `transform`, as [`wipe`]'s `along_x` and `forward`: along its longer
/// side on screen, left to right or bottom to top.
fn wipe_direction(bounds: Rect, transform: Affine2) -> (bool, bool) {
	let x = transform.matrix2.x_axis * bounds.w;
	let y = transform.matrix2.y_axis * bounds.h;
	let (along_x, side) = if x.length_squared() >= y.length_squared() {
		(true, x)
	} else {
		(false, y)
	};
	let forward = if side.x.abs() >= side.y.abs() {
		side.x >= 0.0
	} else {
		side.y <= 0.0
	};
	(along_x, forward)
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
	pub(crate) origin:    Vec2,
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
			origin:    Vec2::new(x, y),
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
			* Affine2::from_translation(Vec2::new(absolute.x(), absolute.y()) - bounds.origin());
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
				* Affine2::from_translation(self.bounds.origin() - placement.origin());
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
	use crate::scene::Cmd;

	fn parsed(source: &str) -> Svg {
		Svg::new(Arc::new(usvg::Tree::from_str(source, &usvg::Options::default()).unwrap()))
	}

	/// The commands `svg` draws into `rect`.
	fn recorded(svg: &Svg, rect: Rect, tint: Option<&Paint>) -> Scene {
		let mut scene = Scene::new();
		svg.draw(&mut scene, rect, tint);
		scene
	}

	/// Whether `a` and `b` are one rect to within rounding.
	fn close(a: Rect, b: Rect) -> bool {
		[a.x - b.x, a.y - b.y, a.w - b.w, a.h - b.h]
			.iter()
			.all(|d| d.abs() < 1e-3)
	}

	/// Asserts that `a` and `b` are the same commands on the same paths in
	/// the same paints, their transforms and layer bounds equal to within
	/// rounding.
	fn assert_same(left: &Scene, right: &Scene) {
		let n = left.command_count();
		assert_eq!(n, right.command_count(), "{left:?}\n{right:?}");
		for ((left, a), (right, b)) in left.commands(0..n).zip(right.commands(0..n)) {
			let same_paint = |a: &crate::scene::PaintRef, b: &crate::scene::PaintRef| {
				a.with(left, |a| b.with(right, |b| a == b))
			};
			#[expect(
				clippy::suspicious_operation_groupings,
				reason = "left's stroke `ak` against right's `bk` is the intended comparison"
			)]
			let same = match (a, b) {
				(Cmd::PushClip(a, ar), Cmd::PushClip(b, br)) => a == b && ar == br,
				(Cmd::PopClip, Cmd::PopClip) | (Cmd::PopLayer, Cmd::PopLayer) => true,
				(Cmd::PushLayer(a), Cmd::PushLayer(b)) => {
					let (a, b) = (left.data.layer(*a).as_ref(), right.data.layer(*b).as_ref());
					let mut moved = b.clone();
					moved.bounds = a.bounds;
					close(a.bounds, b.bounds) && *a == moved
				},
				(
					Cmd::FillPath { path: ap, rule: ar, paint: aw },
					Cmd::FillPath { path: bp, rule: br, paint: bw },
				) => {
					let ((ap, at), (bp, bt)) = (left.data.path(*ap), right.data.path(*bp));
					ap.hash() == bp.hash() && ar == br && at.abs_diff_eq(*bt, 1e-3) && same_paint(aw, bw)
				},
				(
					Cmd::StrokePath { path: ap, stroke: ak, paint: aw },
					Cmd::StrokePath { path: bp, stroke: bk, paint: bw },
				) => {
					let ((ap, at), (bp, bt)) = (left.data.path(*ap), right.data.path(*bp));
					ap.hash() == bp.hash()
						&& left.data.stroke(*ak).1 == right.data.stroke(*bk).1
						&& at.abs_diff_eq(*bt, 1e-3)
						&& same_paint(aw, bw)
				},
				(
					Cmd::SvgRaster { source: a, transform: at },
					Cmd::SvgRaster { source: b, transform: bt },
				) => Arc::ptr_eq(left.data.svg(*a), right.data.svg(*b)) && at.abs_diff_eq(*bt, 1e-3),
				_ => false,
			};
			assert!(same, "{a:?}\n{b:?}");
		}
	}

	/// How many layers `svg` draws into its own canvas and the alphas of
	/// its solid fills and strokes.
	fn layers_and_alphas(svg: &Svg, tint: Option<&Paint>) -> (usize, Vec<f32>) {
		let scene = recorded(svg, Rect::new(0.0, 0.0, 16.0, 16.0), tint);
		let cmds = || scene.commands(0..scene.command_count());
		let layers = cmds()
			.filter(|(_, c)| matches!(c, Cmd::PushLayer(_)))
			.count();
		let alphas = cmds()
			.filter_map(|(_, c)| match c {
				Cmd::FillPath { paint: crate::scene::PaintRef::Solid(c), .. }
				| Cmd::StrokePath { paint: crate::scene::PaintRef::Solid(c), .. } => Some(c.a()),
				_ => None,
			})
			.collect();
		(layers, alphas)
	}

	#[test]
	fn an_opacity_over_one_primitive_draws_in_its_alpha() {
		let tint = Paint::Solid(Rgba::new(0.2, 0.4, 0.6, 0.8));
		// Each drawing with its layers and its alphas, untinted and tinted.
		let cases = [
			// A translucent fill: no layer, and a tint takes its opacity.
			(r##"<path fill="#c70007" fill-opacity="0.5" d="M2 2h12v12H2z"/>"##, 0, vec![0.5], vec![
				0.4,
			]),
			// A group opacity over one stroke goes into the stroke.
			(
				r##"<g opacity="0.5"><path fill="none" stroke="#c70007" stroke-opacity="0.5" d="M2 2h12v12"/></g>"##,
				0,
				vec![0.25],
				vec![0.2],
			),
			// As it does through a plain group.
			(
				r##"<g opacity="0.5"><g transform="translate(1 1)"><path fill="#c70007" d="M2 2h12v12H2z"/></g></g>"##,
				0,
				vec![0.5],
				vec![0.4],
			),
			// A fill and a stroke under one opacity overlap: the layer stays.
			(
				r##"<g opacity="0.5"><path fill="#c70007" stroke="#000" d="M2 2h12v12H2z"/></g>"##,
				1,
				vec![1.0, 1.0],
				vec![0.8, 0.8],
			),
		];
		for (body, layers, own, tinted) in cases {
			let mut svg = parsed(&format!(
				r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">{body}</svg>"#
			));
			assert!(svg.flat.is_some(), "{body}");
			let list = [layers_and_alphas(&svg, None), layers_and_alphas(&svg, Some(&tint))];
			assert_eq!(list, [(layers, own), (layers, tinted)], "{body}");
			svg.flat = None;
			let tree = [layers_and_alphas(&svg, None), layers_and_alphas(&svg, Some(&tint))];
			assert_eq!(tree, list, "{body}");
		}
	}

	#[test]
	fn the_flat_list_draws_what_the_tree_draws() {
		// Nested transformed groups, one of them a layer; fills and strokes
		// in both paint orders, translucent, dashed and in a gradient; a
		// filtered group; a path off the canvas.
		let mut svg = parsed(
			r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><defs><linearGradient id="g"><stop offset="0" stop-color="#44cfff"/><stop offset="1" stop-color="#3b6cff"/></linearGradient><filter id="f"><feGaussianBlur stdDeviation="1"/></filter></defs><g transform="matrix(0.5 0 0 0.5 1 2)"><path fill-opacity="0.45" d="M2 2h12v12H2z"/><g transform="rotate(30 8 8)" opacity="0.5"><path fill="#c70007" stroke="url(#g)" stroke-width="1.45" stroke-linecap="round" d="m3.5 8.5 3 3 6-7"/><path fill="none" stroke="#000" stroke-opacity="0.3" stroke-dasharray="2 1" d="M1 1h30"/></g></g><g filter="url(#f)"><path d="M1 12h3v3H1z"/></g><path paint-order="stroke" fill="#123456" stroke="#000" d="M40 40h4v4h-4z"/><path paint-order="stroke" fill="#123456" stroke="#000" d="M9 9h4v4H9z"/></svg>"##,
		);
		assert!(svg.flat.is_some());
		let tint = Paint::Solid(Rgba::new(0.2, 0.4, 0.6, 0.8));
		let rects = [
			Rect::new(0.0, 0.0, 16.0, 16.0),
			Rect::new(12.25, 7.5, 21.0, 13.0),
			Rect::new(-3.0, 4.0, 3.0, 400.0),
		];
		let draws = |svg: &Svg| -> Vec<Scene> {
			rects
				.iter()
				.flat_map(|&rect| [recorded(svg, rect, None), recorded(svg, rect, Some(&tint))])
				.collect()
		};
		// A reveal ending on the last shape draws from the tree, all of it.
		let mut scene = Scene::new();
		let all = SvgReveal { drawn: svg.shapes(), progress: 0.0 };
		svg.draw_revealed(&mut scene, rects[1], all);
		assert_same(&recorded(&svg, rects[1], None), &scene);
		let flat = draws(&svg);
		svg.flat = None;
		for (flat, tree) in flat.iter().zip(draws(&svg)) {
			assert_same(flat, &tree);
		}
	}

	#[test]
	fn a_partial_reveal_draws_from_the_tree() {
		let svg = parsed(
			r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M0 0h8v8H0z"/><path d="M8 8h8v8H8z"/></svg>"#,
		);
		assert!(svg.flat.is_some());
		let fills = |reveal: SvgReveal| {
			let mut scene = Scene::new();
			svg.draw_revealed(&mut scene, Rect::new(0.0, 0.0, 16.0, 16.0), reveal);
			scene
				.commands(0..scene.command_count())
				.filter(|(_, c)| matches!(c, crate::scene::Cmd::FillPath { .. }))
				.count()
		};
		assert_eq!(fills(SvgReveal { drawn: 0, progress: 0.0 }), 0);
		assert_eq!(fills(SvgReveal { drawn: 1, progress: 0.0 }), 1);
		assert_eq!(fills(SvgReveal::ALL), 2);
	}

	#[test]
	fn clips_masks_and_patterns_keep_the_tree() {
		for body in [
			r#"<defs><clipPath id="c"><circle cx="8" cy="8" r="6"/></clipPath></defs><g clip-path="url(#c)"><path d="M0 0H16V16H0Z"/></g>"#,
			r#"<defs><mask id="m"><rect width="16" height="8" fill="white"/></mask></defs><g mask="url(#m)"><path d="M0 0H16V16H0Z"/></g>"#,
			r#"<defs><pattern id="p" width="4" height="4" patternUnits="userSpaceOnUse"><path d="M0 0H3V4H0Z"/></pattern></defs><path d="M0 0H16V16H0Z" fill="url(#p)"/>"#,
		] {
			let svg = parsed(&format!(
				r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16">{body}</svg>"#
			));
			assert!(svg.flat.is_none(), "{body}");
		}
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
				.commands(0..scene.command_count())
				.any(|(_, c)| matches!(c, crate::scene::Cmd::SvgRaster { .. }))
		);
	}

	#[test]
	fn pattern_tiles_are_culled_to_the_svg_viewport() {
		let svg = parsed(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><defs><pattern id="p" width="1" height="1" patternUnits="userSpaceOnUse"><path d="M0 0H1V1H0Z"/></pattern></defs><path fill="url(#p)" d="M0 0H100000V100000H0Z"/></svg>"#,
		);
		let mut scene = Scene::new();
		svg.draw(&mut scene, Rect::new(5.0, 5.0, 100.0, 100.0), None);
		let n = scene.command_count();
		assert!(matches!(scene.command(0).1, crate::scene::Cmd::PushClip(_, _)));
		assert!(matches!(scene.command(n - 1).1, crate::scene::Cmd::PopClip));
		assert!(n < 1000, "off-canvas pattern tiles must not be recorded");
	}

	#[test]
	fn filter_island_does_not_capture_sibling_geometry() {
		let svg = parsed(
			r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><defs><filter id="f"><feGaussianBlur stdDeviation="2"/></filter></defs><path d="M0 0H10V10H0Z"/><g filter="url(#f)"><path d="M20 20H30V30H20Z"/></g></svg>"#,
		);
		assert!(svg.root.children.iter().any(|op| matches!(op, Op::Path(_))));
		assert!(svg.root.children.iter().any(
			|op| matches!(op, Op::Group(g) if g.children.iter().any(|op| matches!(op, Op::Raster(..))))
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
