//! Replays a [`Plan`] into a [`gfx::Scene`]: clip stack management, layers
//! (transforms, opacity, filters, backdrop filters, masks, blend modes and
//! raster caching), box decorations, custom painters and scrollbars.

use std::{cell::Cell, rc::Rc};

use glam::Mat4;
use rustc_hash::FxHashMap;
use stencil_color::Rgba;

use super::{
	Caches, PaintCx, background, convert,
	geometry::{self, BoxGeom},
	look::Look,
	order::{Item, NO_CLIP, Plan},
	svg_image::SvgCache,
	text,
};
use crate::{
	ComputedStyle, Document, NodeId,
	css::{Keyword, Property, Value},
	gfx, text as txt,
};

/// Width of the overlay scrollbar thumb, CSS px.
const THUMB: f32 = 6.0;
/// Gap between the thumb and the container edge.
const THUMB_INSET: f32 = 2.0;
/// Scrollbar stays fully visible this long after a scroll (ms).
const SCROLLBAR_HOLD: f64 = 1000.0;
/// Then fades out over this long (ms).
const SCROLLBAR_FADE: f64 = 300.0;

/// Scene writer for one build.
pub struct Emitter<'a> {
	/// The document (read-only while painting).
	pub doc:       &'a Document,
	/// Output display list.
	pub scene:     &'a mut gfx::Scene,
	/// Fonts (taken out of the document for the build).
	pub fonts:     &'a mut txt::FontSystem,
	/// GPU for uploads.
	pub gpu:       &'a gfx::Gpu,
	/// Renderer for uploads.
	pub renderer:  &'a mut gfx::Renderer,
	/// SVG image cache.
	pub svgs:      &'a mut SvgCache,
	/// Vector mask cache for painters.
	pub masks:     &'a mut super::MaskCache,
	/// Layer ink bounds by node: `(generation, local rect)`.
	pub ink:       &'a mut FxHashMap<NodeId, (u64, gfx::Rect)>,
	/// SVG `text` boxes in user space, measured while painting.
	pub texts:     &'a mut FxHashMap<NodeId, gfx::Rect>,
	/// Reused glyph buffer.
	pub glyphs:    &'a mut Vec<gfx::GlyphInstance>,
	/// Reused per-span scratch for inline painting.
	pub spans:     &'a mut Vec<text::SpanInfo>,
	/// Reused node list (inline decorations).
	pub nodes:     &'a mut Vec<NodeId>,
	/// Raster scales of layer roots at the last build: `(ideal, used)`.
	raster:        &'a mut FxHashMap<NodeId, super::Raster>,
	/// Texels per CSS px of the current layer's raster (the device scale at
	/// the root): glyph sizes and pixel snapping follow it.
	pub scale:     f32,
	/// Raster translation of the current layer (texel fractions): local `x`
	/// lands on texel `x·scale + offset`; see [`gfx::Layer::raster_offset`].
	pub offset:    [f32; 2],
	/// Device scale.
	device:        f32,
	/// Document time.
	pub now:       f64,
	/// Build counter.
	pub frame:     u64,
	/// Nodes whose painting depends on time (repaint next build).
	pub timed:     &'a mut Vec<NodeId>,
	/// Whether something asked for another frame.
	pub animating: bool,
	/// Snapping origin of the item being painted ([`super::order::Geo::snap`]).
	pub snap:      [f32; 2],
	/// The element whose background paints the canvas
	/// ([`super::canvas_source`]).
	canvas:        NodeId,
	/// Clip bookkeeping, reused across builds.
	clips:         &'a mut Clips,
	/// Where the current layer's clips start in [`Clips::active`].
	start:         usize,
	/// Clip chain at the current layer's boundary.
	base:          u32,
	/// The clip chain the current layer's pushed clips were last synced to
	/// ([`Self::sync`]), when still known.
	synced:        Option<u32>,
}

/// Clip bookkeeping of an [`Emitter`], kept in [`Caches`] so a build
/// allocates nothing once the buffers have grown.
#[derive(Default)]
pub struct Clips {
	/// Clips pushed in every open layer, outermost first; the current
	/// layer's are `active[start..]`.
	active: Vec<u32>,
	/// Saved `(base, start, scale, offset)` of enclosing layers.
	layers: Vec<(u32, usize, f32, [f32; 2])>,
	/// Scratch chain for clip syncing.
	chain:  Vec<u32>,
}

impl<'a> Emitter<'a> {
	/// A writer over `scene` for `doc`.
	pub fn new(
		doc: &'a Document,
		scene: &'a mut gfx::Scene,
		fonts: &'a mut txt::FontSystem,
		gpu: &'a gfx::Gpu,
		renderer: &'a mut gfx::Renderer,
		caches: &'a mut Caches,
		frame: u64,
		timed: &'a mut Vec<NodeId>,
	) -> Self {
		let Caches { masks, svgs, ink, texts, raster, glyphs, spans, nodes, clips } = caches;
		Self {
			doc,
			scene,
			fonts,
			gpu,
			renderer,
			svgs,
			masks,
			ink,
			texts,
			glyphs,
			spans,
			nodes,
			raster,
			scale: doc.scale,
			offset: [0.0; 2],
			device: doc.scale,
			now: doc.now,
			frame,
			timed,
			animating: false,
			snap: [0.0, 0.0],
			canvas: super::canvas_source(doc),
			clips,
			start: 0,
			base: NO_CLIP,
			synced: None,
		}
	}

	/// Paints every item of `plan`.
	pub fn run(&mut self, plan: &Plan) {
		self.clips.active.clear();
		self.clips.layers.clear();
		for item in &plan.items {
			match *item {
				Item::Push { node, geo, space } => {
					let geo = plan.geos[geo as usize];
					let transform = space.map(|s| plan.spaces[s as usize].transform);
					self.sync(plan, geo.clip);
					self.snap = if transform.is_some() {
						[0.0, 0.0]
					} else {
						geo.snap
					};
					let mut layer = self.layer(node, geo.origin, transform);
					let to_screen = space.map(|s| plan.spaces[s as usize].to_viewport);
					let (scale, offset) = self.raster(node, &layer, to_screen);
					layer.raster_scale = Some(scale);
					layer.raster_offset = Some(offset);
					self.scene.push_layer(layer);
					self
						.clips
						.layers
						.push((self.base, self.start, self.scale, self.offset));
					self.start = self.clips.active.len();
					self.scale = scale;
					self.offset = offset;
					self.base = geo.clip;
					// No clips pushed in the new layer yet: its boundary chain.
					self.synced = Some(geo.clip);
				},
				Item::Pop => {
					// Pops the layer's own clips: `active` ends at `start`.
					self.sync(plan, self.base);
					self.scene.pop_layer();
					if let Some((base, start, scale, offset)) = self.clips.layers.pop() {
						self.base = base;
						self.start = start;
						self.scale = scale;
						self.offset = offset;
					}
					self.synced = None;
				},
				Item::Box { node, geo } => {
					let geo = plan.geos[geo as usize];
					self.sync(plan, geo.clip);
					self.snap = geo.snap;
					self.paint_box(node, geo.origin);
				},
				Item::Scrollbar { node, geo } => {
					let geo = plan.geos[geo as usize];
					self.sync(plan, geo.clip);
					self.snap = geo.snap;
					self.scrollbar(node, geo.origin);
				},
			}
		}
		self.sync(plan, self.base);
	}

	/// Makes the pushed clips of the current layer equal the chain of `target`
	/// below the layer boundary.
	fn sync(&mut self, plan: &Plan, target: u32) {
		if self.synced == Some(target) {
			return;
		}
		self.synced = Some(target);
		let Clips { active, chain, .. } = &mut *self.clips;
		chain.clear();
		let mut at = target;
		while at != self.base && at != NO_CLIP {
			chain.push(at);
			at = plan.clips[at as usize].parent;
		}
		chain.reverse();
		let common = active[self.start..]
			.iter()
			.zip(&*chain)
			.take_while(|(a, b)| a == b)
			.count();
		while active.len() > self.start + common {
			active.pop();
			self.scene.pop_clip();
		}
		for &c in &chain[common..] {
			let clip = &plan.clips[c as usize];
			self.scene.push_clip(clip.rect, clip.radii);
			active.push(c);
		}
	}

	/// The layer for stacking context `node` with its box at `origin` (outer
	/// space) and optional space-changing `transform`.
	fn layer(&mut self, node: NodeId, origin: [f32; 2], transform: Option<Mat4>) -> gfx::Layer {
		let doc = self.doc;
		let n = doc.node(node);
		let style = &*n.style.computed;
		let (w, h) = (n.layout.width, n.layout.height);
		let local = if transform.is_some() {
			[0.0, 0.0]
		} else {
			origin
		};
		let border = geometry::snap_rect(gfx::Rect::new(local[0], local[1], w, h), self.snap);
		let mask = background::layer_mask(style, w, h);
		let bounds = if mask.is_some() {
			border
		} else {
			self.ink_bounds(node).translate(local[0], local[1])
		};
		let mut layer = gfx::Layer::new(bounds);
		if let Some(m) = transform {
			layer.transform = m;
		}
		layer.opacity = convert::opacity(style);
		let lens = |id: &str| super::lens_filter(doc, id);
		convert::filters(
			style,
			convert::filter_list(style, Property::Filter),
			&lens,
			&mut layer.filters,
		);
		// A `visibility: hidden` element paints no backdrop (its visible
		// descendants still take its filters, opacity and mask).
		if !convert::hidden(style) {
			convert::filters(
				style,
				convert::filter_list(style, Property::BackdropFilter),
				&lens,
				&mut layer.backdrop,
			);
		}
		if !layer.backdrop.is_empty() {
			layer.backdrop_shape = Some((border, convert::radii(style, w, h)));
		}
		// `clip-path` clips the whole element: content (also clipped through the
		// clip chain, which hit testing uses) and the filtered backdrop.
		layer.clip = geometry::clip_path(style, local, w, h);
		layer.mask = mask;
		layer.blend = convert::blend(style);
		layer
	}

	/// Raster scale and translation for `layer` (rooted at `node`) inside the
	/// current layer. The scale is the current scale times the layer
	/// transform's screen scale, exact once it stops changing and quantized
	/// while it moves (see [`gfx::raster_scale`]); a moving layer asks for one
	/// more build so it settles at the exact scale.
	///
	/// The raster translation (see [`grid_offset`]) follows the same rule:
	/// while the layer's screen translation moves, the previous one is kept
	/// (the cached raster stays valid and composites at the exact position);
	/// once it rests, texels are aligned with device pixels again.
	/// `to_screen` is the layer's local → viewport transform (`None` for
	/// effect-only layers, which share the current layer's texel grid).
	fn raster(
		&mut self,
		node: NodeId,
		layer: &gfx::Layer,
		to_screen: Option<Mat4>,
	) -> (f32, [f32; 2]) {
		let Some(to_screen) = to_screen else {
			self.raster.remove(&node);
			return (self.scale, self.offset);
		};
		let prev = self.raster.get(&node).copied();
		let k = gfx::transform_scale(&layer.transform, &layer.bounds);
		let ideal = self.scale * k;
		let t = to_screen.w_axis;
		let translation = [t.x / t.w, t.y / t.w];
		// In motion when the ideal scale or the screen position changed since
		// the last build (beyond float noise from the transform math).
		let moving = prev.is_some_and(|r| {
			(r.ideal - ideal).abs() > ideal * 1e-4
				|| (r.translation[0] - translation[0]).abs() > 1e-3
				|| (r.translation[1] - translation[1]).abs() > 1e-3
		});
		if moving {
			self.animating = true;
		}
		let scale = if k == 1.0 {
			self.scale
		} else {
			match prev {
				// Moving: keep the raster within the hysteresis band.
				Some(r) if moving => gfx::raster_scale(ideal, self.device, Some(r.scale), false),
				// At rest: the exact scale, keeping the previous value's bits
				// when it already is (it keys glyph sizes and raster caches).
				Some(r) => {
					let exact = gfx::raster_scale(ideal, self.device, None, true);
					if (r.scale - exact).abs() <= exact * 1e-4 {
						r.scale
					} else {
						exact
					}
				},
				None => gfx::raster_scale(ideal, self.device, None, true),
			}
		};
		let offset = match prev {
			// Moving: keep the raster translation; it composites at the exact
			// position.
			Some(r) if moving && r.scale == scale => r.offset,
			Some(r) if r.scale == scale => {
				// At rest: align texels with device pixels (once).
				let exact = grid_offset(&to_screen, scale, self.device);
				let near = |a: f32, b: f32| {
					let d = (a - b).abs();
					d.min(1.0 - d) <= 1e-3
				};
				if near(exact[0], r.offset[0]) && near(exact[1], r.offset[1]) {
					r.offset
				} else {
					exact
				}
			},
			_ => grid_offset(&to_screen, scale, self.device),
		};
		self
			.raster
			.insert(node, super::Raster { ideal, scale, offset, translation });
		(scale, offset)
	}

	/// Snaps a horizontal CSS px coordinate of the current layer to its
	/// raster's texel grid (device pixels when composited 1:1).
	pub fn snap_x(&self, v: f32) -> f32 {
		((v * self.scale + self.offset[0]).round() - self.offset[0]) / self.scale
	}

	/// Vertical counterpart of [`Self::snap_x`].
	pub fn snap_y(&self, v: f32) -> f32 {
		((v * self.scale + self.offset[1]).round() - self.offset[1]) / self.scale
	}

	/// Ink bounds of a layer root in its border-box space, cached per content
	/// generation.
	fn ink_bounds(&mut self, node: NodeId) -> gfx::Rect {
		let generation = self.doc.node(node).paint.generation;
		if let Some((g, r)) = self.ink.get(&node)
			&& *g == generation
		{
			return *r;
		}
		let r = ink(self.doc, node);
		self.ink.insert(node, (generation, r));
		r
	}

	/// Paints one box: outer shadows, backgrounds (or the gradient rim),
	/// inset shadows, borders, custom painter and inline content.
	fn paint_box(&mut self, node: NodeId, origin: [f32; 2]) {
		let doc = self.doc;
		let n = doc.node(node);
		let look = Look::of_node(n);
		if look.hidden {
			return;
		}
		let source = self.canvas;
		let propagated = source != doc.root();
		let paints_canvas = node == doc.root() && propagated;
		let has_inline = n.layout.inline.is_some() || !n.layout.anonymous.is_empty();
		let svg = n.tag() == Some(crate::Tag::Svg) && !n.children.is_empty();
		let content = n.painter.is_some() || has_inline || svg;
		if !(paints_canvas
			|| look.decorated
			|| look.outline
			|| content
			|| n.layout.symbol.is_some())
		{
			// Nothing of its own to paint.
			return;
		}
		let style = &*n.style.computed;
		let g = BoxGeom::of(doc, node, origin, self.snap);
		if paints_canvas {
			let canvas = BoxGeom {
				border:  gfx::Rect::new(0.0, 0.0, doc.viewport[0], doc.viewport[1]),
				radii:   gfx::Radii::ZERO,
				widths:  [0.0; 4],
				padding: [0.0; 4],
			};
			background::paint_background(self, &doc.node(source).style.computed, &canvas);
		}
		if look.decorated {
			paint_decorations(self, style, &g, !(propagated && node == source));
		}
		if let Some(symbol) = n.layout.symbol {
			self.marker_symbol(style, &g, symbol);
		}
		if !content {
			if look.outline {
				paint_outline(self, style, &g);
			}
			return;
		}
		let axes = convert::overflow_clip(style);
		let clipped = axes[0] || axes[1] || n.tag().is_some_and(crate::Tag::is_text_field);
		if clipped {
			let (r, radii) = if axes[0] || axes[1] {
				g.overflow_clip(axes)
			} else {
				(g.padding_box(), g.padding_radii())
			};
			self.scene.push_clip(r, radii);
		}
		if let Some(painter) = n.painter.as_ref().map(Rc::clone) {
			let animate = Cell::new(false);
			let mut cx = PaintCx {
				scene: &mut *self.scene,
				node,
				origin,
				content: g.content_box(),
				style,
				scale: self.scale,
				now: self.now,
				doc,
				fonts: &mut *self.fonts,
				gpu: self.gpu,
				renderer: &mut *self.renderer,
				masks: &mut *self.masks,
				frame: self.frame,
				animate: &animate,
			};
			painter(&mut cx);
			if animate.get() {
				self.timed.push(node);
				self.animating = true;
			}
		}
		if svg {
			super::svg::paint(self, node, &g);
		}
		if has_inline {
			text::paint_inline(self, node, origin, &g);
		}
		if clipped {
			self.scene.pop_clip();
		}
		if look.outline {
			paint_outline(self, style, &g);
		}
	}

	/// Paints a `disc`/`circle`/`square` list marker symbol in the marker's
	/// `color`.
	fn marker_symbol(
		&mut self,
		style: &ComputedStyle,
		g: &BoxGeom,
		symbol: crate::layout::MarkerSymbol,
	) {
		let [x, y, w, h] = symbol.rect;
		let rect = gfx::Rect::new(g.border.x + x, g.border.y + y, w, h);
		let color = style.color(Property::Color);
		let round = gfx::Radii::all(w.min(h) * 0.5);
		match symbol.shape {
			crate::layout::SymbolShape::Disc => {
				self.scene.fill(rect, round, &gfx::Paint::Solid(color));
			},
			crate::layout::SymbolShape::Square => {
				self
					.scene
					.fill(rect, gfx::Radii::ZERO, &gfx::Paint::Solid(color));
			},
			crate::layout::SymbolShape::Circle => {
				self
					.scene
					.border(rect, round, [1.0; 4], [color; 4], [gfx::LineStyle::Solid; 4]);
			},
		}
	}

	/// Paints the overlay scrollbar thumbs of a scroll container.
	fn scrollbar(&mut self, node: NodeId, origin: [f32; 2]) {
		let doc = self.doc;
		let n = doc.node(node);
		let style = &*n.style.computed;
		let last = n.input.last_scroll;
		if last <= 0.0 {
			return;
		}
		let age = self.now - last;
		let alpha = if age < SCROLLBAR_HOLD {
			1.0
		} else if age < SCROLLBAR_HOLD + SCROLLBAR_FADE {
			1.0 - ((age - SCROLLBAR_HOLD) / SCROLLBAR_FADE) as f32
		} else {
			return;
		};
		self.timed.push(node);
		self.animating = true;
		let color = match style.get(Property::ScrollbarColor) {
			Value::Colors(c) if !c.is_empty() => c[0],
			_ => Rgba::new(0.0, 0.0, 0.0, 0.42),
		}
		.fade(alpha);
		let g = BoxGeom::of(doc, node, origin, self.snap);
		let pb = g.padding_box();
		let l = &n.layout;
		let [sx, sy] = convert::overflow_scroll(style);
		let paint = gfx::Paint::Solid(color);
		let radii = gfx::Radii::all(THUMB * 0.5);
		let v = sy && l.scroll_height > pb.h + 0.5;
		let hz = sx && l.scroll_width > pb.w + 0.5;
		if v {
			let len = pb.h - 2.0 * THUMB_INSET - if hz { THUMB + THUMB_INSET } else { 0.0 };
			let thumb = (len * pb.h / l.scroll_height).max(24.0).min(len);
			let t = (n.scroll[1] / (l.scroll_height - pb.h)).clamp(0.0, 1.0);
			let r = gfx::Rect::new(
				pb.right() - THUMB - THUMB_INSET,
				pb.y + THUMB_INSET + t * (len - thumb),
				THUMB,
				thumb,
			);
			self.scene.fill(r, radii, &paint);
		}
		if hz {
			let len = pb.w - 2.0 * THUMB_INSET - if v { THUMB + THUMB_INSET } else { 0.0 };
			let thumb = (len * pb.w / l.scroll_width).max(24.0).min(len);
			let t = (n.scroll[0] / (l.scroll_width - pb.w)).clamp(0.0, 1.0);
			let r = gfx::Rect::new(
				pb.x + THUMB_INSET + t * (len - thumb),
				pb.bottom() - THUMB - THUMB_INSET,
				thumb,
				THUMB,
			);
			self.scene.fill(r, radii, &paint);
		}
	}
}

/// Paints box decorations of `style` over `g`: outer shadows, background (or
/// the gradient rim), inset shadows and borders. `background` is false for
/// the body when its background was propagated to the canvas.
pub fn paint_decorations(
	e: &mut Emitter<'_>,
	style: &ComputedStyle,
	g: &BoxGeom,
	background: bool,
) {
	let shadows = convert::shadows(style);
	for s in shadows.iter().rev().filter(|s| !s.inset) {
		let s = convert::shadow(style, s);
		if s.color.a() > 0.0 {
			e.scene.shadow(g.border, g.radii, &s);
		}
	}
	if background {
		if background::is_ring_mask(style) {
			background::paint_ring(e, style, g);
		} else {
			background::paint_background(e, style, g);
		}
	}
	if shadows.iter().any(|s| s.inset) {
		let pb = g.padding_box();
		let pr = g.padding_radii();
		for s in shadows.iter().rev().filter(|s| s.inset) {
			let s = convert::shadow(style, s);
			if s.color.a() > 0.0 {
				e.scene.shadow(pb, pr, &s);
			}
		}
	}
	paint_border(e, style, g);
}

/// Paints the border of `g` (non-`none` sides with width).
fn paint_border(e: &mut Emitter<'_>, style: &ComputedStyle, g: &BoxGeom) {
	const SIDES: [(Property, Property); 4] = [
		(Property::BorderTopStyle, Property::BorderTopColor),
		(Property::BorderRightStyle, Property::BorderRightColor),
		(Property::BorderBottomStyle, Property::BorderBottomColor),
		(Property::BorderLeftStyle, Property::BorderLeftColor),
	];
	let mut widths = g.widths;
	let mut colors = [Rgba::TRANSPARENT; 4];
	let mut styles = [gfx::LineStyle::Solid; 4];
	let mut any = false;
	for (i, (sp, cp)) in SIDES.iter().enumerate() {
		let visible = !matches!(style.keyword(*sp), Some(Keyword::None | Keyword::Hidden) | None);
		colors[i] = style.color(*cp);
		styles[i] = line_style(style.keyword(*sp));
		if !visible {
			widths[i] = 0.0;
		}
		any |= widths[i] > 0.0 && colors[i].a() > 0.0;
	}
	if any {
		e.scene.border(g.border, g.radii, widths, colors, styles);
	}
}

/// The stroke pattern of a `border-style` / `outline-style` keyword; styles
/// without a pattern of their own (`double`, `groove`, ...) paint solid.
const fn line_style(k: Option<Keyword>) -> gfx::LineStyle {
	match k {
		Some(Keyword::Dashed) => gfx::LineStyle::Dashed,
		Some(Keyword::Dotted) => gfx::LineStyle::Dotted,
		_ => gfx::LineStyle::Solid,
	}
}

/// The outline's outer edge distance from the border box (`outline-offset`
/// plus `outline-width`) and its width and color; `None` when no outline
/// paints (`outline-width` computes to 0 for `none` / `hidden`).
pub(super) fn outline(style: &ComputedStyle) -> Option<(f32, f32, Rgba)> {
	let width = style.px(Property::OutlineWidth, 0.0);
	let color = style.color(Property::OutlineColor);
	let visible = !matches!(
		style.keyword(Property::OutlineStyle),
		Some(Keyword::None | Keyword::Hidden) | None
	);
	(visible && width > 0.0 && color.a() > 0.0)
		.then(|| (style.px(Property::OutlineOffset, 0.0) + width, width, color))
}

/// Paints the outline of `g` (CSS UI 4 §5.4): an `outline-width` rim whose
/// outer edge lies `outline-offset + outline-width` outside the border box
/// (inside for negative offsets), following the border radii like Chrome.
/// Painted after the box's content, outside its own overflow clip.
fn paint_outline(e: &mut Emitter<'_>, style: &ComputedStyle, g: &BoxGeom) {
	let Some((outset, width, color)) = outline(style) else {
		return;
	};
	let rect = g.border.outset(outset);
	if rect.w <= 0.0 || rect.h <= 0.0 {
		return;
	}
	let grow = |r: [f32; 2]| {
		if r[0] > 0.0 && r[1] > 0.0 {
			[(r[0] + outset).max(0.0), (r[1] + outset).max(0.0)]
		} else {
			[0.0; 2]
		}
	};
	let radii = gfx::Radii {
		tl: grow(g.radii.tl),
		tr: grow(g.radii.tr),
		br: grow(g.radii.br),
		bl: grow(g.radii.bl),
	}
	.clamped(&rect);
	let line = line_style(style.keyword(Property::OutlineStyle));
	e.scene
		.border(rect, radii, [width; 4], [color; 4], [line; 4]);
}

/// Paint extent of `node`'s subtree in its border-box space: border box,
/// outer shadows, outline, filter spill, inline content and non-clipped
/// descendants (through their transforms).
pub fn ink(doc: &Document, node: NodeId) -> gfx::Rect {
	let n = doc.node(node);
	let style = &*n.style.computed;
	let l = &n.layout;
	let mut r = convert::shadow_extent(style, l.width, l.height);
	if let Some((outset, ..)) = outline(style).filter(|(outset, ..)| *outset > 0.0) {
		r = r.union(&gfx::Rect::new(0.0, 0.0, l.width, l.height).outset(outset));
	}
	let margin = convert::filter_margin(style);
	if margin > 0.0 {
		r = r.outset(margin);
	}
	for inline in l.inline.iter().chain(&l.anonymous) {
		let p = &inline.paragraph;
		let w = p
			.lines
			.iter()
			.map(|line| line.width)
			.fold(p.width, f32::max);
		let text = gfx::Rect::new(inline.origin[0], inline.origin[1], w, p.height);
		r = r.union(&text);
	}
	let axes = convert::overflow_clip(style);
	if axes[0] && axes[1] {
		return r;
	}
	if n.tag() == Some(crate::Tag::Svg) {
		return super::svg::ink(doc, node).map_or(r, |content| r.union(&content));
	}
	let mut stack: smallvec::SmallVec<[NodeId; 16]> =
		doc.children(node).iter().rev().copied().collect();
	while let Some(c) = stack.pop() {
		let cn = doc.node(c);
		if cn.is_text() || convert::display_none(&cn.style.computed) {
			continue;
		}
		if !cn.layout.has_box {
			stack.extend(cn.children.iter().rev().copied());
			continue;
		}
		let (_, m) = geometry::to_parent(doc, c);
		let child = geometry::map_rect(&m, &ink(doc, c));
		r = r.union(&child);
	}
	r
}

/// Snaps a CSS px coordinate to the device pixel grid.
pub fn snap(v: f32, scale: f32) -> f32 {
	(v * scale).round() / scale
}

/// Texel-grid offset for a layer composited through `to_screen` (local →
/// viewport CSS px) at raster `scale`: the fractional device px of its
/// screen translation when the layer is axis-aligned and resampled 1:1, so
/// its texels land on device pixels; zero otherwise.
fn grid_offset(to_screen: &Mat4, scale: f32, device: f32) -> [f32; 2] {
	let Some((sx, sy, tx, ty)) = gfx::axis_aligned(to_screen) else {
		return [0.0; 2];
	};
	let one = |k: f32| (k * device / scale - 1.0).abs() < 1e-3;
	if !one(sx) || !one(sy) {
		return [0.0; 2];
	}
	[(tx * device).rem_euclid(1.0), (ty * device).rem_euclid(1.0)]
}
