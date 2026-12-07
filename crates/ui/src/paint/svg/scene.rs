use std::{convert::Infallible, num::NonZeroU32, ops::Range, sync::Arc};

use stencil_color::Rgba;
use stencil_hash::HashMap;
use stencil_math::{Affine2, Rect, Vec2};
use stencil_path::{Path, StrokeStyle};
use stencil_svg::{
	MaskType, PaintOrder,
	eval::{
		self, Bounds, ClipStep, GradientKind, GradientStep, GroupKind, GroupStep, ImageStep,
		MaskStep, PatternStep, Placement, PositionedGlyph, ResolvedFill, ResolvedFilter,
		ResolvedStroke, ResourceKey, ShapeStep, Sink, StyleColor, TextStep,
	},
};
use stencil_svg_gfx::emit::{self, Pattern};

use super::{Emitter, host::Dom, mat4, shaper::LiveShaper};
use crate::{NodeId, css::Property, gfx};

mod filters;
mod glyphs;

/// Reusable arena for the live SVG sink's draws and resolved resources.
///
/// The evaluator completes groups bottom-up; the scene opens them before
/// drawing. Command lists concatenate in constant time without copying draws.
#[derive(Default)]
pub struct Scratch {
	entries:   Vec<Entry>,
	groups:    Vec<Group>,
	shapes:    Vec<ShapeDraw>,
	clips:     Vec<Clip>,
	masks:     Vec<Mask>,
	patterns:  Vec<Tile>,
	glyphs:    Vec<PositionedGlyph>,
	runs:      Vec<TextDraw>,
	paints:    HashMap<ResourceKey<NodeId>, (Brush, f32)>,
	clip_keys: HashMap<ResourceKey<NodeId>, usize>,
	mask_keys: HashMap<ResourceKey<NodeId>, usize>,
}

impl Scratch {
	/// Clears transient draws and resources while retaining their allocations.
	pub(super) fn clear(&mut self) {
		self.entries.clear();
		self.groups.clear();
		self.shapes.clear();
		self.clips.clear();
		self.masks.clear();
		self.patterns.clear();
		self.glyphs.clear();
		self.runs.clear();
		self.paints.clear();
		self.clip_keys.clear();
		self.mask_keys.clear();
	}

	fn push(&mut self, to: &mut Content, op: Op) {
		self.entries.push(Entry { next: None, op });
		let item = NonZeroU32::new(
			u32::try_from(self.entries.len()).expect("SVG evaluation limits the arena"),
		);
		self.chain(to, item, item);
	}

	fn chain(&mut self, to: &mut Content, first: Link, last: Link) {
		if first.is_none() {
			return;
		}
		if let Some(tail) = to.last {
			self.entries[idx(tail)].next = first;
		} else {
			to.first = first;
		}
		to.last = last;
	}

	/// Replays evaluated SVG content into the frame.
	pub(super) fn draw(&self, emitter: &mut Emitter<'_>, content: Content, visible: Option<Rect>) {
		self.replay(emitter, content, Affine2::IDENTITY, Frame { world: Affine2::IDENTITY, visible });
	}
}

type Link = Option<NonZeroU32>;

const fn idx(link: NonZeroU32) -> usize {
	link.get() as usize - 1
}

struct Entry {
	next: Link,
	op:   Op,
}

enum Op {
	Shape(usize),
	Group(usize),
	Text(usize),
}

/// A command list and its accumulated bounds.
#[derive(Clone, Copy, Default)]
pub(super) struct Content {
	first:  Link,
	last:   Link,
	bounds: Bounds,
}

/// Resolved paint in SVG user space.
#[derive(Clone)]
pub(super) enum Brush {
	/// A uniform color.
	Solid(Rgba),
	/// A gradient with its transform into the painted element's space.
	Gradient { map: Affine2, kind: GradientKind, spread: gfx::Spread, stops: Arc<[gfx::Stop]> },
	/// A repeating tile indexed in the scratch arena.
	Pattern { tile: usize, map: Affine2 },
}

impl Brush {
	// Shape paints remain in path coordinates; `map` is used only when
	// coverage is emitted in viewport space or to the glyph atlas.
	fn native(&self, map: Affine2, opacity: f32) -> Option<gfx::Paint> {
		Some(match self {
			Self::Solid(color) => gfx::Paint::Solid(color.with_alpha(opacity)),
			Self::Gradient { map: transform, kind, spread, stops } => {
				let transform = map * *transform;
				let stops = if opacity == 1.0 {
					stops.clone()
				} else {
					stops
						.iter()
						.map(|stop| gfx::Stop { color: stop.color.fade(opacity), ..*stop })
						.collect()
				};
				emit::gradient_paint(transform, *kind, *spread, stops)
			},
			Self::Pattern { .. } => return None,
		})
	}
}

const fn color(color: StyleColor) -> Rgba {
	match color {
		StyleColor::Concrete(color) => color,
		StyleColor::Context => Rgba::BLACK,
	}
}

struct Tile {
	step:    PatternStep,
	content: Content,
}
struct Clip {
	step:    ClipStep<usize>,
	content: Content,
	inset:   bool,
}
struct Mask {
	step:    MaskStep<usize>,
	content: Content,
}

type Effects = GroupStep<usize, usize, filters::Filter>;
struct Group {
	node:       NodeId,
	step:       Effects,
	content:    Content,
	output_ink: Option<Rect>,
}

struct ShapeDraw {
	path:   Path,
	fill:   Option<ResolvedFill<Brush>>,
	stroke: Option<ResolvedStroke<Brush>>,
	order:  PaintOrder,
	edges:  gfx::Edges,
	local:  Affine2,
}

enum TextGeometry {
	Glyphs(Range<usize>),
	Outline(Path),
}

struct TextDraw {
	geometry: TextGeometry,
	face:     u32,
	size:     f32,
	fill:     Option<ResolvedFill<Brush>>,
	stroke:   Option<ResolvedStroke<Brush>>,
	order:    PaintOrder,
	opacity:  f32,
	bounds:   Rect,
	local:    Affine2,
	node:     NodeId,
	edges:    gfx::Edges,
}

impl Sink<Dom<'_>> for Scratch {
	type Clip = usize;
	type Content = Content;
	type Filter = filters::Filter;
	type Mask = usize;
	type Paint = Brush;
	type Shaping<'fonts> = LiveShaper<'fonts>;

	fn has_content(&self, content: &Content) -> bool {
		content.bounds.object.is_some() || content.first.is_some()
	}

	fn append(&mut self, parent: &mut Content, child: Content) {
		self.chain(parent, child.first, child.last);
		merge(&mut parent.bounds, child.bounds);
	}

	fn bounds(&mut self, content: &mut Content, _placement: Placement) -> Bounds {
		content.bounds
	}

	fn group(
		&mut self,
		host: &Dom<'_>,
		parent: &mut Content,
		node: NodeId,
		step: Effects,
		content: Content,
	) {
		let mut bounds = content.bounds;
		if step.kind == GroupKind::Resource {
			bounds.object = None;
		}
		if step.opacity <= 0.0 {
			bounds.ink = None;
		}
		if !step.filters.is_empty()
			&& let Some(ink) = bounds.ink.as_mut()
		{
			let style = &host.doc.node(node).style.computed;
			for filter in step.filters.iter().filter(|filter| filter.active(style)) {
				*ink = filter.output(style, step.viewport, *ink);
			}
		}
		let output_ink = bounds.ink;
		if let Some(clip) = step.viewport_clip {
			bounds.ink = bounds.ink.map(|ink| ink.intersect(&clip));
		}
		merge(&mut parent.bounds, map(bounds, step.placement.local));
		if content.first.is_none() || step.opacity <= 0.0 {
			return;
		}
		let layer_shape = !matches!(step.kind, GroupKind::Root | GroupKind::Anonymous)
			&& !step.clip_only
			&& super::super::look::Look::of_node(host.doc.node(node))
				.shape
				.is_some();
		if step.placement.local == Affine2::IDENTITY
			&& !step.effect_scope
			&& step.viewport_clip.is_none()
			&& step.blend != eval::Blend::PlusLighter
			&& !layer_shape
		{
			self.chain(parent, content.first, content.last);
		} else {
			let index = self.groups.len();
			self.groups.push(Group { node, step, content, output_ink });
			self.push(parent, Op::Group(index));
		}
	}

	fn shape(&mut self, _: &Dom<'_>, content: &mut Content, _: NodeId, step: ShapeStep<Brush>) {
		merge(&mut content.bounds, step.source_bounds());
		if !step.visible || step.fill.is_none() && step.stroke.is_none() {
			return;
		}
		let index = self.shapes.len();
		let edges = emit::edges(step.rendering);
		self.shapes.push(ShapeDraw {
			path: step.path,
			fill: step.fill,
			stroke: step.stroke,
			order: step.order,
			edges,
			local: step.placement.local,
		});
		self.push(content, Op::Shape(index));
	}

	fn image(&mut self, _: &Dom<'_>, _: &mut Content, _: NodeId, step: ImageStep<Infallible>) {
		match step.image {}
	}

	fn solid(&mut self, paint: StyleColor) -> Brush {
		Brush::Solid(color(paint))
	}

	fn place_paint(&mut self, mut paint: Brush, placement: Affine2) -> Option<Brush> {
		match &mut paint {
			Brush::Solid(_) => {},
			Brush::Gradient { map, .. } | Brush::Pattern { map, .. } => *map = placement * *map,
		}
		Some(paint)
	}

	fn gradient(&mut self, _: &Dom<'_>, _: NodeId, step: GradientStep) -> Brush {
		let spread = emit::spread(step.spread);
		let stops = step
			.stops
			.into_iter()
			.map(|stop| gfx::Stop {
				offset: stop.offset,
				color:  color(stop.color).fade(stop.opacity),
			})
			.collect();
		Brush::Gradient { map: step.transform, kind: step.kind, spread, stops }
	}

	fn pattern(&mut self, _: &Dom<'_>, _: NodeId, step: PatternStep, content: Content) -> Brush {
		let tile = self.patterns.len();
		let map = step.transform;
		self.patterns.push(Tile { step, content });
		Brush::Pattern { tile, map }
	}

	fn clip(
		&mut self,
		host: &Dom<'_>,
		node: NodeId,
		step: ClipStep<usize>,
		content: Content,
	) -> usize {
		let index = self.clips.len();
		self.clips.push(Clip {
			step,
			content,
			inset: host.doc.node(node).tag() != Some(crate::Tag::ClipPath),
		});
		index
	}

	fn mask(&mut self, _: &Dom<'_>, _: NodeId, step: MaskStep<usize>, content: Content) -> usize {
		let index = self.masks.len();
		self.masks.push(Mask { step, content });
		index
	}

	fn filter(
		&mut self,
		_: &Dom<'_>,
		filter: ResolvedFilter<NodeId, Infallible, Content>,
	) -> Self::Filter {
		filters::lower(filter)
	}

	fn url_filter(&mut self, host: &Dom<'_>, id: &str) -> Option<Self::Filter> {
		super::super::filter_source(host.doc, id).map(filters::Filter::native)
	}

	fn registered_filter(
		&mut self,
		_: &Dom<'_>,
		_: NodeId,
		property: Property,
		index: usize,
		spec: eval::FilterSpec<'_>,
		_: Rect,
	) -> Option<Self::Filter> {
		filters::Filter::registered(property, index, spec)
	}

	fn registered_filters(&self) -> bool {
		true
	}

	fn backdrop_filters(&self) -> bool {
		true
	}

	fn cached_paint(&self, key: ResourceKey<NodeId>) -> Option<(Brush, f32)> {
		self.paints.get(&key).cloned()
	}

	fn cache_paint(&mut self, key: ResourceKey<NodeId>, paint: &(Brush, f32)) {
		self.paints.insert(key, paint.clone());
	}

	fn cached_clip(&self, key: ResourceKey<NodeId>) -> Option<usize> {
		self.clip_keys.get(&key).copied()
	}

	fn cache_clip(&mut self, key: ResourceKey<NodeId>, clip: &usize) {
		self.clip_keys.insert(key, *clip);
	}

	fn cached_mask(&self, key: ResourceKey<NodeId>) -> Option<usize> {
		self.mask_keys.get(&key).copied()
	}

	fn cache_mask(&mut self, key: ResourceKey<NodeId>, mask: &usize) {
		self.mask_keys.insert(key, *mask);
	}

	fn text(
		&mut self,
		_: &Dom<'_>,
		content: &mut Content,
		_: NodeId,
		step: &TextStep<'_, NodeId, Brush>,
		shaping: &mut LiveShaper<'_>,
	) {
		self.record_text(content, step, shaping);
	}
}

fn merge(to: &mut Bounds, from: Bounds) {
	if let Some(r) = from.object {
		to.object = Some(to.object.map_or(r, |old| old.union(&r)));
	}
	if let Some(r) = from.ink {
		to.ink = Some(to.ink.map_or(r, |old| old.union(&r)));
	}
}

fn map(bounds: Bounds, transform: Affine2) -> Bounds {
	if transform == Affine2::IDENTITY {
		return bounds;
	}
	Bounds {
		object: bounds.object.map(|r| r.transform(&transform)),
		ink:    bounds.ink.map(|r| r.transform(&transform)),
	}
}

#[derive(Clone, Copy)]
struct Frame {
	world:   Affine2,
	visible: Option<Rect>,
}

impl Frame {
	fn clip(self, rect: Rect, transform: Affine2) -> Self {
		let rect = rect.transform(&(self.world * transform));
		Self { visible: Some(self.visible.map_or(rect, |old| old.intersect(&rect))), ..self }
	}
}

impl Scratch {
	fn replay(&self, e: &mut Emitter<'_>, content: Content, m: Affine2, frame: Frame) {
		let mut next = content.first;
		while let Some(index) = next {
			let entry = &self.entries[idx(index)];
			next = if Some(index) == content.last {
				None
			} else {
				entry.next
			};
			match entry.op {
				Op::Group(i) => self.draw_group(e, &self.groups[i], m, frame),
				Op::Shape(i) => {
					let shape = &self.shapes[i];
					self.outline(
						e,
						&shape.path,
						shape.fill.as_ref(),
						shape.stroke.as_ref(),
						shape.order,
						m * shape.local,
						frame,
						shape.edges,
						1.0,
					);
				},
				Op::Text(i) => self.draw_text(e, &self.runs[i], m, frame),
			}
		}
	}

	fn draw_group(&self, e: &mut Emitter<'_>, group: &Group, parent: Affine2, frame: Frame) {
		let Group { node, step, content, output_ink } = group;
		let m = parent * step.placement.local;
		if !m.inverse().is_finite() {
			return;
		}
		let clip = step.clip.map(|i| &self.clips[i]);
		let inset = clip.filter(|c| c.inset).and_then(|c| self.single_clip(c));
		let mask_clip = clip.filter(|_| inset.is_none());
		let blend = emit::eval_blend(step.blend);
		let doc = e.doc;
		let style = &*doc.node(*node).style.computed;
		let active = |filter: &&filters::Filter| filter.active(style);
		let filters = || step.filters.iter().filter(active);
		let backdrop = || step.backdrop_filters.iter().filter(active);
		let has_backdrop = step.visible && backdrop().next().is_some();
		let has_filters = has_backdrop || filters().next().is_some();
		let look = super::super::look::Look::of_node(e.doc.node(*node));
		let inside = !matches!(step.kind, GroupKind::Root | GroupKind::Anonymous) && !step.clip_only;
		let local = inside && (look.local_space || has_backdrop);
		let effects = mask_clip.is_some() || step.mask.is_some();
		let opacity = step.opacity;
		let bounds = content.bounds.ink;
		let folded = opacity < 1.0 && !has_filters && !effects && !local && blend == gfx::BlendMode::Normal
			&& !step.isolate && step.viewport_clip.is_none() && inset.is_none()
			&& content.first == content.last && content.first.is_some_and(|id| {
				matches!(self.entries[idx(id)].op, Op::Shape(i) if self.shapes[i].stroke.is_none() || self.shapes[i].fill.is_none())
			});
		if folded {
			let Op::Shape(i) = self.entries[idx(content.first.expect("a single shape"))].op else {
				unreachable!()
			};
			let shape = &self.shapes[i];
			self.outline(
				e,
				&shape.path,
				shape.fill.as_ref(),
				shape.stroke.as_ref(),
				shape.order,
				m * shape.local,
				frame,
				shape.edges,
				opacity,
			);
			return;
		}
		let need_layer = has_filters
			|| effects
			|| local
			|| opacity < 1.0
			|| blend != gfx::BlendMode::Normal
			|| step.isolate;
		let Some(source) = bounds else { return };
		let padded = |r: Rect, m| r.transform(&m).outset(1.0);
		let inner = if local { Affine2::IDENTITY } else { m };
		let frame = if local {
			Frame { world: frame.world * m, ..frame }
		} else {
			frame
		};
		let source_bounds = padded(source, inner);
		let mut outer_bounds = source_bounds;
		if need_layer {
			outer_bounds = padded(output_ink.unwrap_or(source), inner);
			let separate_filter = effects && has_filters;
			let mut layer = gfx::Layer::new(if separate_filter {
				outer_bounds
			} else {
				source_bounds
			});
			layer.blend = blend;
			layer.opacity = opacity;
			if local {
				layer.transform = mat4(&m);
			}
			if separate_filter {
				e.scene.push_layer(layer);
				layer = gfx::Layer::new(source_bounds);
			}
			if inside && look.shape.is_some() {
				layer.shape = super::super::filters::layer_shape(
					e.doc,
					*node,
					style,
					step.viewport.w,
					step.viewport.h,
				);
			}
			for filter in filters() {
				filter.emit(e, *node, step.viewport, source, inner, &mut layer.filters);
			}
			if has_backdrop {
				let border = Rect::from_origin_size(Vec2::ZERO, step.viewport);
				for filter in backdrop() {
					filter.emit(e, *node, step.viewport, border, inner, &mut layer.backdrop);
				}
				if !layer.backdrop.is_empty() {
					layer.backdrop_shape =
						Some((border, super::super::convert::radii(style, border.w, border.h)));
				}
			}
			e.scene.push_layer(layer);
		}
		if let Some((path, rule, transform)) = inset {
			e.scene.push_path_clip(path, rule, inner * transform);
		}
		let body_frame = if let Some(rect) = step.viewport_clip {
			emit::push_rect_clip(e.scene, rect, inner);
			frame.clip(rect, inner)
		} else {
			frame
		};
		self.replay(e, *content, inner, body_frame);
		if step.viewport_clip.is_some() {
			e.scene.pop_clip();
		}
		if inset.is_some() {
			e.scene.pop_clip();
		}
		if effects && has_filters {
			e.scene.pop_layer();
		}
		if let Some(clip) = mask_clip {
			self.draw_clip(e, clip, outer_bounds, inner, frame);
		}
		if let Some(i) = step.mask {
			self.draw_mask(e, &self.masks[i], outer_bounds, inner, frame);
		}
		if need_layer {
			e.scene.pop_layer();
		}
	}

	fn single_clip<'a>(&'a self, clip: &Clip) -> Option<(&'a Path, gfx::FillRule, Affine2)> {
		if clip.step.nested.is_some() || clip.content.first != clip.content.last {
			return None;
		}
		let Op::Shape(i) = self.entries[idx(clip.content.first?)].op else {
			return None;
		};
		let shape = &self.shapes[i];
		Some((&shape.path, shape.fill.as_ref()?.rule, clip.step.transform * shape.local))
	}

	fn draw_clip(&self, e: &mut Emitter<'_>, clip: &Clip, bounds: Rect, m: Affine2, frame: Frame) {
		emit::push_mask(e.scene, bounds, false);
		self.replay(e, clip.content, m * clip.step.transform, frame);
		if let Some(i) = clip.step.nested {
			self.draw_clip(e, &self.clips[i], bounds, m, frame);
		}
		e.scene.pop_layer();
	}

	fn draw_mask(&self, e: &mut Emitter<'_>, mask: &Mask, bounds: Rect, m: Affine2, frame: Frame) {
		emit::push_mask(e.scene, bounds, mask.step.kind == MaskType::Luminance);
		let region = mask.step.rect;
		if region.transform(&m).intersects(&bounds) {
			emit::push_rect_clip(e.scene, region, m);
			self.replay(e, mask.content, m * mask.step.content.local, frame.clip(region, m));
			if let Some(i) = mask.step.nested {
				self.draw_mask(e, &self.masks[i], bounds, m, frame);
			}
			e.scene.pop_clip();
		}
		e.scene.pop_layer();
	}

	#[expect(
		clippy::too_many_arguments,
		reason = "resolved SVG coverage, placement and paint order"
	)]
	fn outline(
		&self,
		e: &mut Emitter<'_>,
		path: &Path,
		fill: Option<&ResolvedFill<Brush>>,
		stroke: Option<&ResolvedStroke<Brush>>,
		order: PaintOrder,
		m: Affine2,
		frame: Frame,
		edges: gfx::Edges,
		opacity: f32,
	) {
		let fill = |e: &mut Emitter<'_>| {
			if let Some(fill) = fill {
				self.coverage(
					e,
					path,
					fill.rule,
					None,
					m,
					Affine2::IDENTITY,
					frame,
					&fill.paint,
					fill.opacity * opacity,
					edges,
				);
			}
		};
		let stroke = |e: &mut Emitter<'_>| {
			if let Some(stroke) = stroke {
				let transformed;
				let (path, placement, paint_map) = if stroke.viewport_space {
					let world = frame.world * m;
					let Some(path) = path.transformed(&world) else {
						return;
					};
					transformed = path;
					(&transformed, frame.world.inverse(), world)
				} else {
					(path, m, Affine2::IDENTITY)
				};
				self.coverage(
					e,
					path,
					gfx::FillRule::NonZero,
					Some(&stroke.style),
					placement,
					paint_map,
					frame,
					&stroke.paint,
					stroke.opacity * opacity,
					edges,
				);
			}
		};
		match order {
			PaintOrder::FillAndStroke => {
				fill(e);
				stroke(e);
			},
			PaintOrder::StrokeAndFill => {
				stroke(e);
				fill(e);
			},
		}
	}

	#[expect(clippy::too_many_arguments, reason = "resolved SVG coverage and paint placement")]
	fn coverage(
		&self,
		e: &mut Emitter<'_>,
		path: &Path,
		rule: gfx::FillRule,
		stroke: Option<&StrokeStyle>,
		m: Affine2,
		paint_map: Affine2,
		frame: Frame,
		brush: &Brush,
		opacity: f32,
		edges: gfx::Edges,
	) {
		if opacity <= 0.0 {
			return;
		}
		let prepared = stroke.map(|stroke| gfx::prepare_stroke(path, stroke));
		let draw = |scene: &mut gfx::Scene, paint: &gfx::Paint| {
			emit::draw_outlined(scene, path, rule, prepared.as_ref(), m, paint, edges);
		};
		if let Brush::Pattern { tile, map } = brush {
			let bounds = prepared
				.as_ref()
				.map_or_else(|| path.bounds(), |stroke| stroke.bounds(path));
			self.pattern_draw(
				e,
				&self.patterns[*tile],
				m * paint_map * *map,
				bounds.transform(&m),
				frame,
				opacity,
				draw,
			);
		} else if let Some(paint) = brush.native(paint_map, opacity) {
			draw(e.scene, &paint);
		}
	}

	#[expect(clippy::too_many_arguments, reason = "resolved pattern tile and coverage packet")]
	fn pattern_draw(
		&self,
		e: &mut Emitter<'_>,
		tile: &Tile,
		m: Affine2,
		mut bounds: Rect,
		frame: Frame,
		opacity: f32,
		coverage: impl FnOnce(&mut gfx::Scene, &gfx::Paint),
	) {
		let inverse = m.inverse();
		if !inverse.is_finite() || tile.content.first.is_none() {
			return;
		}
		if let Some(visible) = frame.visible {
			bounds = bounds.intersect(&visible.transform(&frame.world.inverse()));
		}
		let pattern = Pattern {
			bounds,
			coverage: bounds.transform(&inverse),
			tile: tile.step.rect,
			transform: m,
			opacity,
			tile_clip: None,
		};
		if let Some(tiles) = pattern.begin(e.scene) {
			for placement in tiles.placements() {
				let rect = tiles.push_clip(e.scene, placement);
				self.replay(
					e,
					tile.content,
					placement * tile.step.content.local,
					frame.clip(rect, placement),
				);
				e.scene.pop_clip();
			}
			tiles.finish(e.scene, coverage);
		}
	}
}
