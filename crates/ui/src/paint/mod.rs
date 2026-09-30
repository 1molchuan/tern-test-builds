//! Painting: turns the laid-out tree into a [`gfx::Scene`].
//!
//! Follows CSS painting order (stacking contexts from positioned z-index,
//! opacity < 1, transforms, filters, backdrop filters, masks, blend modes and
//! `will-change`), emits backgrounds, borders, shadows, text, custom
//! [`Painter`] content and replaced content (inline SVG subtrees through
//! [`svg`]), and wraps effect groups in
//! [`gfx::Layer`]s; the renderer reuses each layer's raster across frames
//! while its content is unchanged. Repaints are driven by
//! [`crate::Dirty::PAINT`]. The same property trees drive [`client_rect`]
//! (`getBoundingClientRect`) and [`hit_test`].
//!
//! Content and geometry changes carry [`crate::Dirty::CONTENT`] until paint
//! consumes them, even after layout clears its own flags. Composite-only
//! changes preserve local ink bounds but invalidate ancestor content.
//!
//! Layer policy: a stacking context gets a layer when it has opacity < 1, a
//! non-translation transform (translations fold into coordinates), a
//! filter, backdrop filter, gradient mask (not the rim idiom, which paints
//! as a ring), a blend mode, or `will-change: transform/opacity`. Transformed
//! layers are rasterized at their screen scale and translation once those
//! settle (see `Emitter::raster`).

mod background;
mod convert;
mod emit;
mod geometry;
mod hit;
mod masks;
mod order;
pub mod svg;
mod svg_image;
mod text;
mod turbulence;
pub(crate) mod web;

use std::{
	cell::{Cell, Ref, RefCell},
	rc::Rc,
};

use rustc_hash::FxHashMap;
use stencil_color::{PremulRgba8, Rgba};

pub(crate) use self::geometry::{map_rect, to_parent, to_parent_content, to_viewport};
pub use self::{
	hit::{client_rect, hit_test, to_local},
	masks::MaskCache,
};
use crate::{ComputedStyle, Dirty, Document, ImageKey, NodeId, css::Property, gfx, text as txt};

/// Rounded corners of the window the document fills, which the document
/// draws itself ([`Document::set_window_corners`]): a window whose system
/// frame is the app's own (Linux client-side decorations).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WindowCorners {
	/// Corner radius in CSS px.
	pub radius: f32,
	/// What fills the rounded viewport under the document: the color the
	/// window would otherwise be cleared to, since the corners outside it
	/// must stay transparent.
	pub fill:   Rgba,
}

impl WindowCorners {
	/// The rounded viewport of a `width` × `height` document.
	pub(crate) fn shape(self, [width, height]: [f32; 2]) -> (gfx::Rect, gfx::Radii) {
		let rect = gfx::Rect::new(0.0, 0.0, width, height);
		(rect, gfx::Radii::all(self.radius).clamped(&rect))
	}
}

impl Document {
	/// Rounds the viewport's corners (`None`: square, the default): every
	/// scene then starts with the rounded viewport filled with
	/// [`WindowCorners::fill`] and clips everything to it, screen transitions
	/// ([`crate::effect`]) included, so the renderer clears the corners
	/// outside it to transparent. Screenshots ([`crate::screenshot`]) keep
	/// their own framing: the corners come out in the page's canvas color.
	/// Takes effect with the next [`Document::scene`].
	pub fn set_window_corners(&mut self, corners: Option<WindowCorners>) {
		let corners = corners.filter(|c| c.radius > 0.0);
		if self.paint.corners != corners {
			self.paint.corners = corners;
			self.paint.dirty = true;
		}
	}

	/// The rounded viewport [`Document::set_window_corners`] set.
	pub const fn window_corners(&self) -> Option<WindowCorners> {
		self.paint.corners
	}
}

/// Custom content painter installed with [`Document::set_painter`].
pub type Painter = Rc<dyn Fn(&mut PaintCx<'_>)>;

/// What a [`Painter`] draws with.
///
/// Coordinates are the scene's current space
/// (the node's transform, clip and layer are already applied): draw relative
/// to [`PaintCx::content`] / [`PaintCx::origin`], never assuming 0,0.
pub struct PaintCx<'a> {
	/// Display list to append to.
	pub scene:   &'a mut gfx::Scene,
	/// The node being painted.
	pub node:    NodeId,
	/// Border-box top-left in scene coordinates.
	pub origin:  [f32; 2],
	/// The content box in scene coordinates.
	pub content: gfx::Rect,
	/// The node's computed style (for `color`, `stroke`, `stroke-width`, …).
	pub style:   &'a ComputedStyle,
	/// Device pixels per CSS px.
	pub scale:   f32,
	/// Document time in ms (for painters that animate).
	pub now:     f64,
	/// The document, for image lookups and reading other nodes.
	pub doc:     &'a Document,
	/// Fonts (for painters that shape text).
	pub fonts:   &'a mut txt::FontSystem,
	gpu:         &'a gfx::Gpu,
	renderer:    &'a mut gfx::Renderer,
	masks:       &'a mut MaskCache,
	frame:       u64,
	animate:     &'a Cell<bool>,
}

impl PaintCx<'_> {
	/// The renderer handle of a registered image, once uploaded.
	pub fn image(&self, key: ImageKey) -> Option<gfx::ImageId> {
		self.doc.images.get(&key).and_then(|entry| entry.uploaded)
	}

	/// A cached A8 mask for `(key, size_px)`, rasterized by `draw` (alpha of
	/// the pixmap) and uploaded on a miss.
	pub fn vector_mask(
		&mut self,
		key: u64,
		size_px: [u32; 2],
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		self
			.masks
			.get_or_insert(key, size_px, self.frame, self.gpu, self.renderer, draw)
	}

	/// A cached premultiplied RGBA raster for `(key, size_px)`, drawn with
	/// `draw` into a transparent pixmap on a miss (diagrams, pictures). Draw
	/// it with `scene.image`.
	pub fn raster_image(
		&mut self,
		key: u64,
		size_px: [u32; 2],
		draw: &dyn Fn(&mut tiny_skia::PixmapMut<'_>),
	) -> Option<gfx::ImageId> {
		self
			.masks
			.get_or_insert_color(key, size_px, self.frame, self.gpu, self.renderer, draw)
	}

	/// The cached raster for `(key, size_px)` from [`Self::raster_image`] or
	/// [`Self::insert_raster_image`], without drawing on a miss.
	pub fn cached_raster_image(&mut self, key: u64, size_px: [u32; 2]) -> Option<gfx::ImageId> {
		self.masks.get_color(key, size_px, self.frame)
	}

	/// Uploads a premultiplied RGBA raster drawn elsewhere (e.g. on a worker
	/// thread) as the cached raster for `(key, size_px)`; `pixels` holds
	/// `size_px[0] * size_px[1]` of them.
	pub fn insert_raster_image(
		&mut self,
		key: u64,
		size_px: [u32; 2],
		pixels: Vec<PremulRgba8>,
	) -> gfx::ImageId {
		self
			.masks
			.insert_color(key, size_px, pixels, self.frame, self.gpu, self.renderer)
	}

	/// Asks for another frame and a repaint of this node (time-based painters).
	pub fn request_frame(&self) {
		self.animate.set(true);
	}
}

/// Per-node paint bookkeeping.
#[derive(Clone, Debug, Default)]
pub struct NodePaint {
	/// Bumped whenever the node's painted output changes (keys cached ink
	/// bounds).
	pub generation: u64,
}

/// How a transformed layer was rasterized at the last build (for the
/// scale / translation settling in `Emitter::raster`).
#[derive(Clone, Copy, Debug)]
pub struct Raster {
	/// Ideal raster scale (texels per CSS px).
	ideal:       f32,
	/// Raster scale used.
	scale:       f32,
	/// Raster translation used (texel fractions).
	offset:      [f32; 2],
	/// Screen position of the layer's local origin (viewport CSS px).
	translation: [f32; 2],
}

/// Caches reused across builds.
#[derive(Default)]
pub struct Caches {
	masks:  MaskCache,
	svgs:   svg_image::SvgCache,
	ink:    FxHashMap<NodeId, (u64, gfx::Rect)>,
	/// SVG `text` boxes (user space) measured at their last paint.
	texts:  FxHashMap<NodeId, gfx::Rect>,
	/// Per transformed layer root: its raster at the last build.
	raster: FxHashMap<NodeId, Raster>,
	glyphs: Vec<gfx::GlyphInstance>,
	spans:  Vec<text::SpanInfo>,
	nodes:  Vec<NodeId>,
	/// The emitter's clip bookkeeping: pushed clips, enclosing layers and
	/// the chain scratch.
	clips:  emit::Clips,
}

/// Document-wide paint state.
#[derive(Default)]
pub struct PaintState {
	/// Something needs repainting.
	pub dirty:     bool,
	/// The last built display list.
	pub scene:     gfx::Scene,
	/// The window's rounded corners ([`Document::set_window_corners`]).
	corners:       Option<WindowCorners>,
	/// SVG filters referenced by `backdrop-filter: url(#id)` / `filter:
	/// url(#id)`, keyed by id without `#`: displacement lenses the app
	/// registers (the page's `#lens` / `#xlens`). Unregistered or not yet
	/// uploaded lenses are skipped.
	pub lens:      FxHashMap<String, Lens>,
	/// Whether the last build painted something time-based (caret, scrollbar
	/// fade, animating painters) and wants another frame.
	pub animating: bool,
	order:         Order,
	/// Buffers of [`Document::web_layers`](crate::Document::web_layers).
	web:           web::Scratch,
	caches:        Caches,
	frame:         u64,
	timed:         Vec<NodeId>,
	dirty_nodes:   Vec<NodeId>,
}

/// The paint order of the document as it is, built once per change to what
/// it orders and shared by painting, hit testing and web view placement.
///
/// `plan` is what [`order::Plan::build`] makes of the document as it was at
/// `built`. While the [`Key::structure`] of the document's [`plan_key`] stays
/// `built`'s, only scroll offsets changed since, and
/// [`order::Plan::rescroll`] brings the plan up to date without rebuilding
/// it.
#[derive(Default)]
struct Order {
	/// The last built order.
	plan:  RefCell<order::Plan>,
	/// The [`plan_key`] `plan` is up to date at: `None` before the first
	/// build and after one over pending style or layout work.
	built: Cell<Option<Key>>,
}

/// A document state a paint order is up to date at (see [`plan_key`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
	/// [`Document::structure_generation`]: every change to what
	/// [`order::Plan`] reads (tree, styles, layout, viewport) but scroll
	/// offsets bumps it.
	structure:  u64,
	/// [`Document::generation`]: scroll offsets bump it too.
	generation: u64,
}

/// The key a paint order built now stays valid under. `None` while style or
/// layout work is pending: the flush applying it changes what the order
/// reads after the generation that announced it.
fn plan_key(doc: &Document) -> Option<Key> {
	(!doc.styles.dirty && !doc.layout.dirty)
		.then(|| Key { structure: doc.structure_generation(), generation: doc.generation() })
}

/// Brings `plan`, up to date at `built`, up to date with `doc`: kept while
/// the key holds, rescrolled when only scroll offsets changed, otherwise
/// rebuilt. Returns the key it is now up to date at.
fn update(doc: &Document, plan: &mut order::Plan, built: Option<Key>) -> Option<Key> {
	let key = plan_key(doc);
	match (built, key) {
		(Some(built), Some(key)) if built == key => {},
		(Some(built), Some(key)) if built.structure == key.structure && plan.rescroll(doc) => {},
		_ => plan.build(doc),
	}
	key
}

/// The paint order of `doc` as it is: the cached one brought up to date in
/// place.
fn plan(doc: &Document) -> Ref<'_, order::Plan> {
	let order = &doc.paint.order;
	let built = order.built.get();
	if built.is_none() || built != plan_key(doc) {
		order
			.built
			.set(update(doc, &mut order.plan.borrow_mut(), built));
	}
	order.plan.borrow()
}

/// A displacement filter for `url(#id)` references (an SVG `feImage` +
/// `feDisplacementMap` lens).
///
/// The app registers it in [`PaintState::lens`] (glass bar, expanded
/// surface) so page CSS like `backdrop-filter: url(#lens)` refracts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lens {
	/// The displacement map, registered with [`Document::add_image`]
	/// (straight RGBA, R/G = x/y offset around 128).
	pub map:      ImageKey,
	/// Displacement scale per output channel (R, G, B), logical px.
	pub scale:    [f32; 3],
	/// Blur sigma applied to the source before displacing, logical px.
	pub pre_blur: f32,
}

impl Lens {
	/// The renderer filter once the map is uploaded.
	fn resolve(&self, doc: &Document) -> Option<gfx::Filter> {
		let map = doc.images.get(&self.map)?.uploaded?;
		Some(gfx::Filter::Displacement { map, scale: self.scale, pre_blur: self.pre_blur })
	}
}

/// Resolves a `url(#id)` filter reference (id without `#`) through
/// [`PaintState::lens`].
pub(crate) fn lens_filter(doc: &Document, id: &str) -> Option<gfx::Filter> {
	doc.paint.lens.get(id)?.resolve(doc)
}

/// Whether `style` paints any background (color or image layer).
fn has_background(style: &ComputedStyle) -> bool {
	style.color(Property::BackgroundColor).a() > 0.0
		|| matches!(style.get(Property::BackgroundImage), crate::css::Value::Images(l) if l.iter().any(|i| *i != crate::css::Image::None))
}

/// The element whose background paints the canvas: the root, or the body
/// when the root's background is transparent (CSS Backgrounds 3 §2.11.2).
pub(crate) fn canvas_source(doc: &Document) -> NodeId {
	let root = doc.root();
	if has_background(&doc.node(root).style.computed) {
		root
	} else {
		doc.body()
	}
}

/// The canvas background color hosts should clear with.
pub fn canvas_color(doc: &Document) -> Rgba {
	doc.node(canvas_source(doc))
		.style
		.computed
		.color(Property::BackgroundColor)
}

/// Bumps generations for dirty nodes: the node itself (unless only its
/// composite properties changed) and every ancestor (whose rasters contain
/// it).
fn invalidate(doc: &mut Document) {
	let mut dirty = std::mem::take(&mut doc.paint.dirty_nodes);
	dirty.clear();
	for &id in &doc.paint.timed {
		if let Some(n) = doc.nodes.get_mut(id) {
			n.dirty.insert(Dirty::PAINT | Dirty::CONTENT);
		}
	}
	for (id, n) in doc.nodes.iter_mut() {
		if n.dirty.contains(Dirty::PAINT) {
			n.dirty.remove(Dirty::PAINT);
			dirty.push(id);
		}
	}
	for &id in &dirty {
		let Some(n) = doc.nodes.get_mut(id) else {
			continue;
		};
		if n.dirty.contains(Dirty::CONTENT) {
			n.dirty.remove(Dirty::CONTENT);
			n.paint.generation += 1;
		}
		let mut at = n.parent;
		while let Some(p) = at {
			let pn = &mut doc.nodes[p];
			pn.paint.generation += 1;
			at = pn.parent;
		}
	}
	doc.paint.dirty_nodes = dirty;
}

/// Rebuilds [`PaintState::scene`], rasterizing and uploading images on first
/// use.
pub(crate) fn build(doc: &mut Document, gpu: &gfx::Gpu, renderer: &mut gfx::Renderer) {
	invalidate(doc);
	doc.paint.dirty = false;
	doc.paint.frame += 1;
	let frame = doc.paint.frame;
	let built = doc.paint.order.built.get();
	let mut scene = std::mem::take(&mut doc.paint.scene);
	// Out of the cell while painting: a painter hit-testing meanwhile
	// builds its own into the emptied one.
	let mut plan = std::mem::take(doc.paint.order.plan.get_mut());
	doc.paint.order.built.set(None);
	let mut caches = std::mem::take(&mut doc.paint.caches);
	let mut timed = std::mem::take(&mut doc.paint.timed);
	let mut fonts = std::mem::take(&mut doc.fonts);
	scene.clear();
	timed.clear();
	let corners = doc.paint.corners.map(|c| (c.shape(doc.viewport), c.fill));
	if let Some(((rect, radii), fill)) = corners {
		scene.fill(rect, radii, &gfx::Paint::Solid(fill));
		scene.push_clip(rect, radii);
	}
	let key = update(doc, &mut plan, built);
	let animating = {
		let mut e = emit::Emitter::new(
			doc,
			&mut scene,
			&mut fonts,
			gpu,
			renderer,
			&mut caches,
			frame,
			&mut timed,
		);
		e.run(&plan);
		e.animating
	};
	if corners.is_some() {
		scene.pop_clip();
	}
	caches.svgs.evict(renderer, frame);
	caches.masks.evict(renderer, frame);
	caches.ink.retain(|id, _| doc.nodes.contains_key(*id));
	caches.texts.retain(|id, _| doc.nodes.contains_key(*id));
	caches.raster.retain(|id, _| doc.nodes.contains_key(*id));
	doc.fonts = fonts;
	let ps = &mut doc.paint;
	ps.scene = scene;
	*ps.order.plan.get_mut() = plan;
	ps.order.built.set(key);
	ps.caches = caches;
	ps.animating = animating || !timed.is_empty();
	ps.dirty = ps.animating;
	ps.timed = timed;
}
