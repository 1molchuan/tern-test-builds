//! Inline SVG: `svg` element subtrees built at runtime, styled by the cascade
//! and painted natively by the `svg` element's box.
//!
//! # Building content
//!
//! SVG elements are ordinary document nodes with the [`Tag`] variants `G`,
//! `Defs`, `LinearGradient`, `Stop`, `Path`, `Circle`, `Line`, `Rect`,
//! `Mask` and `Text` (the page's `svg('path', {…})` helper is
//! [`Document::create`] plus [`Document::set_attr`]):
//!
//! ```ignore
//! let svg = ui.create(Tag::Svg);
//! ui.add_class(svg, "threads");
//! ui.set_attr(svg, "viewBox", "0 0 400 300");
//! let core = ui.create(Tag::Path);
//! ui.add_class(core, "core");
//! ui.set_attr(core, "pathLength", 1);
//! ui.set_attr(core, "stroke", "url(#tg-1)");
//! ui.append(svg, core);
//! // every frame:
//! ui.set_attr(core, "d", "M10 10 C80 0 120 90 200 60");
//! ui.style(core).set(P::StrokeDasharray, Value::Dashes(vec![Length::Px(0.4), Length::Px(1.0)]));
//! ```
//!
//! or with `ui!` (tags are the SVG names, attributes pass through):
//!
//! ```ignore
//! ui!(ui, cluster =>
//!     <svg class="rails" viewBox="0 0 400 300">
//!         <line x1="0" y1="0" x2="40" y2="30" stroke-opacity="0.2"/>
//!         <circle class="bead" cx="20" cy="15" r="2.4"/>
//!     </svg>
//! );
//! ```
//!
//! # Model
//!
//! - The outer `svg` is a CSS replaced box (sized by CSS, or by its
//!   `width`/`height` presentation attributes); its content gets no CSS boxes.
//!   `viewBox` + `preserveAspectRatio` (default `xMidYMid meet`) map user space
//!   onto the content box; `overflow: hidden` (the UA default) clips to it.
//! - Presentation attributes (`fill`, `stroke`, `stroke-width`,
//!   `stroke-opacity`, `stop-color`, `opacity`, `font-size`, …) are
//!   author-level hints below every author rule ([`crate::style`]); setting one
//!   re-runs only the cascade of that element. Geometry attributes (`d`, `cx`,
//!   `r`, `x1`, `offset`, `transform`, `pathLength`, `viewBox`, …) are read
//!   here at paint time, so setting them only repaints. CSS transitions,
//!   keyframes and `animate()` on SVG properties run through the cascade.
//! - Painted: `path` (full `d` grammar), `circle`, `line`, `rect` (`rx`/`ry`),
//!   `text` (`x`, `y`, `text-anchor`, fill), `g` (`transform`, `opacity`,
//!   `display`); `fill`/`stroke` colors or `url(#id)` `linearGradient`s
//!   (`userSpaceOnUse` / `objectBoundingBox`, `gradientTransform`, `stop`
//!   `offset`, `stop-color`, `stop-opacity`); `fill-opacity`, `stroke-opacity`,
//!   `stroke-width`, `stroke-linecap`, `stroke-dasharray`, `stroke-dashoffset`
//!   (scaled by `pathLength`); `opacity` (folded into the paint for
//!   single-paint shapes, else a group layer); `filter` (layer); `clip-path:
//!   inset()` (fill-box reference); `mask="url(#id)"` (luminance of the mask's
//!   shapes, `maskUnits`, `maskContentUnits`).
//! - Strokes and axis-aligned circle/rect fills go to the GPU
//!   ([`gfx::Scene::stroke`], `fill`, `ring`); other fills and every masked
//!   shape are A8 coverage rasterized with tiny-skia, cached by geometry.
//! - [`crate::paint::hit_test`] finds SVG elements by their filled and stroked
//!   geometry, honoring `pointer-events` and `visibility`.
//!
//! Gaps: joins are always round (the GPU stroker has no miter/bevel joins);
//! masked text and text strokes are not painted masked/stroked; `tspan`,
//! `use`, `pattern`, `radialGradient`, `clipPath` elements, markers and
//! nested `svg` elements are not supported; `url(#id)` references resolve
//! inside the same outer `svg` only.
//!
//! [`Tag`]: crate::Tag
//! [`Document::create`]: crate::Document::create
//! [`Document::set_attr`]: crate::Document::set_attr

mod attrs;
pub mod path;

use std::{
	cell::RefCell,
	hash::{Hash, Hasher},
};

use glam::{Affine2, Mat4, Vec2, Vec4};
use rustc_hash::FxHasher;
use slotmap::Key;
use stencil_color::{PremulRgba8, Rgba};

use self::path::{Path, Polylines};
use super::{convert, emit::Emitter, geometry};
use crate::{
	ComputedStyle, Document, Node, NodeId, Tag,
	css::{Keyword, Length, Property, Value},
	gfx, style, text as txt,
};

/// Curve flattening tolerance, device px.
const TOLERANCE_PX: f32 = 0.2;
/// Largest side of a CPU-rasterized fill or mask, device px.
const MAX_RASTER_PX: f32 = 4096.0;
/// Width or height at or below which a path has no area to fill, device px:
/// tiny-skia's `SCALAR_NEARLY_ZERO`, below which its `fill_path` refuses the
/// path with a warning.
const NEARLY_ZERO_PX: f32 = 1.0 / 4096.0;

thread_local! {
	/// [`apply_mask`]'s buffers, reused across rasters (painting never
	/// re-enters it).
	static MASK_SCRATCH: RefCell<MaskScratch> = RefCell::default();
}

/// What [`apply_mask`] rasterizes into.
#[derive(Default)]
struct MaskScratch {
	/// Premultiplied RGBA of the mask content.
	lum:  Vec<u8>,
	/// The mask region's coverage.
	clip: Option<tiny_skia::Mask>,
	/// Geometry scratch.
	sc:   Scratch,
}

/// A resolved `mask="url(#id)"` reference in scene space.
#[derive(Clone, Copy, Debug)]
struct MaskRef {
	/// The `mask` element.
	node:    NodeId,
	/// Mask content user space → scene.
	content: Affine2,
	/// Unit square → scene: the mask region.
	region:  Affine2,
	/// Scene-space bounds of the region.
	bounds:  gfx::Rect,
	/// Hash of the mask's content and placement (raster cache key part).
	key:     u64,
}

/// A shape's geometry in user space.
#[derive(Clone, Copy, Debug)]
enum Shape {
	/// `circle`.
	Circle {
		/// Center.
		c: Vec2,
		/// Radius.
		r: f32,
	},
	/// `rect`.
	Rect {
		/// Top-left corner.
		p:  Vec2,
		/// Size.
		s:  Vec2,
		/// Corner radii.
		rr: Vec2,
	},
	/// `path` / `line`: the outline is in the painter's [`Path`] scratch.
	Outline,
}

/// Painter state for one `svg` element.
struct Cx<'c, 'a> {
	/// The scene writer.
	e:      &'c mut Emitter<'a>,
	/// The outer `svg` (scope of `url(#id)` references).
	root:   NodeId,
	/// Viewport size in user units (percentage basis).
	vp:     [f32; 2],
	/// Scene-space region CPU rasters are clipped to (`None` inside
	/// transformed layers).
	limit:  Option<gfx::Rect>,
	/// Outline scratch.
	path:   Path,
	/// The user-space outline kept for the stroke while the fill maps
	/// `path` to scene and device space.
	user:   Path,
	/// Flattening scratch.
	lines:  Polylines,
	/// Stroke point scratch.
	points: Vec<[f32; 2]>,
	/// Extent query scratch.
	sc:     Scratch,
}

/// The user space of `svg` element `n` with box geometry `g`: user → scene
/// transform and the viewport size in user units. `None` when a zero-size
/// `viewBox` disables rendering. Without a `viewBox` a user unit is a CSS px
/// at the `svg`'s zoom (its content is never zoomed itself).
///
/// The content starts at the pixel-snapped content box but keeps the size it
/// was laid out at: the snapped box's size moves by a px with where its
/// edges fall, and a `viewBox` stretched over it would scale the drawing up
/// and down as the box moves by fractions of a px (a formula shrinking and
/// growing as its transcript scrolls).
fn viewport(n: &Node, g: &geometry::BoxGeom) -> Option<(Affine2, [f32; 2])> {
	let snapped = g.content_box();
	let l = &n.layout;
	let [bt, br, bb, bl] = l.border;
	let [pt, pr, pb, pl] = l.padding;
	let content = gfx::Rect::new(
		snapped.x,
		snapped.y,
		(l.width - bl - br - pl - pr).max(0.0),
		(l.height - bt - bb - pt - pb).max(0.0),
	);
	let base = Affine2::from_translation(Vec2::new(content.x, content.y));
	match attrs::view_box(n) {
		Some(vb) if vb[2] > 0.0 && vb[3] > 0.0 => {
			Some((base * attrs::Aspect::of(n).map(vb, content.w, content.h), [vb[2], vb[3]]))
		},
		Some(_) => None,
		None => {
			let zoom = n.style.computed.zoom();
			Some((base * Affine2::from_scale(Vec2::splat(zoom)), [content.w / zoom, content.h / zoom]))
		},
	}
}

/// Whether `svg` element `n` has element children to paint.
fn has_content(doc: &Document, n: &Node) -> bool {
	n.children
		.iter()
		.any(|&c| doc.node(c).tag().is_some_and(Tag::is_svg_content))
}

/// Paints the content of `svg` element `node` whose box geometry is `g`
/// (called from the box painter after its decorations and painter, inside
/// its overflow clip).
pub(super) fn paint(e: &mut Emitter<'_>, node: NodeId, g: &geometry::BoxGeom) {
	let doc = e.doc;
	let n = doc.node(node);
	if !has_content(doc, n) {
		return;
	}
	let content = g.content_box();
	let Some((m, vp)) = viewport(n, g) else {
		return;
	};
	let axes = convert::overflow_clip(&n.style.computed);
	let limit = if axes[0] && axes[1] {
		content
	} else {
		content.outset(content.w.max(content.h).max(256.0))
	};
	let mut cx = Cx {
		e,
		root: node,
		vp,
		limit: Some(limit),
		path: Path::default(),
		user: Path::default(),
		lines: Polylines::default(),
		points: Vec::new(),
		sc: Scratch::default(),
	};
	for &c in &n.children {
		paint_node(&mut cx, c, m, None);
	}
}

/// Paint extent of `svg` element `node`'s content in its border-box space
/// (layer bounds of an enclosing stacking context).
pub(super) fn ink(doc: &Document, node: NodeId) -> Option<gfx::Rect> {
	let n = doc.node(node);
	if !has_content(doc, n) {
		return None;
	}
	let g = geometry::BoxGeom::of(doc, node, [0.0, 0.0], [0.0, 0.0]);
	let (m, vp) = viewport(n, &g)?;
	let mut sc = Scratch::default();
	let mut out: Option<[Vec2; 2]> = None;
	for &c in &n.children {
		out = union(out, node_extent(doc, c, m, vp, true, &mut sc));
	}
	out.map(to_rect)
}

/// `getBoundingClientRect` of SVG content element `node`: its object
/// bounding box (fill geometry, no stroke; a `g` unions its rendered
/// children) mapped through the CTM and the outer `svg`'s transforms to
/// viewport px, as Blink reports it. Empty for non-rendered elements
/// (`defs` content, `display: none` subtrees, detached nodes).
pub(super) fn client_rect(doc: &Document, node: NodeId) -> gfx::Rect {
	let mut chain: smallvec::SmallVec<[NodeId; 8]> = smallvec::smallvec![node];
	let mut root = None;
	for a in doc.ancestors(node) {
		if doc.node(a).tag() == Some(Tag::Svg) {
			root = Some(a);
			break;
		}
		chain.push(a);
	}
	let Some(root) = root else {
		return gfx::Rect::default();
	};
	let rn = doc.node(root);
	if !rn.layout.has_box || convert::display_none(&rn.style.computed) {
		return gfx::Rect::default();
	}
	let rendered = chain.iter().all(|&c| {
		let n = doc.node(c);
		n.tag().is_some_and(renders) && !convert::display_none(&n.style.computed)
	});
	if !rendered {
		return gfx::Rect::default();
	}
	let g = geometry::BoxGeom::of(doc, root, [0.0, 0.0], [0.0, 0.0]);
	let Some((mut m, vp)) = viewport(rn, &g) else {
		return gfx::Rect::default();
	};
	for &c in chain.iter().rev() {
		let n = doc.node(c);
		m *= local_transform(doc, c, &n.style.computed, vp);
	}
	let mut sc = Scratch::default();
	let Some(bbox) = content_extent(doc, node, Affine2::IDENTITY, vp, false, &mut sc) else {
		return gfx::Rect::default();
	};
	let to_viewport = geometry::to_viewport(doc, root) * mat4(&m);
	geometry::map_rect(&to_viewport, &to_rect(bbox))
}

/// The topmost SVG element of `svg` element `node` (box geometry `g`) under
/// scene point `p` whose filled or stroked geometry is hit and whose
/// `pointer-events` is not `none`.
pub(super) fn hit(doc: &Document, node: NodeId, g: &geometry::BoxGeom, p: Vec2) -> Option<NodeId> {
	let n = doc.node(node);
	if !has_content(doc, n) {
		return None;
	}
	let (m, vp) = viewport(n, g)?;
	let mut sc = Scratch::default();
	n.children
		.iter()
		.rev()
		.find_map(|&c| hit_node(doc, c, m, vp, p, &mut sc))
}

// ---------------------------------------------------------------------------
// Tree walk

/// Whether `tag` renders directly (the rest are only referenced).
const fn renders(tag: Tag) -> bool {
	matches!(tag, Tag::G | Tag::Path | Tag::Circle | Tag::Line | Tag::Rect | Tag::Text)
}

/// The element's own transform: CSS `transform` when set (about
/// `transform-origin`, view-box reference), else the `transform` attribute.
fn local_transform(doc: &Document, node: NodeId, style: &ComputedStyle, vp: [f32; 2]) -> Affine2 {
	let affine = |m: Mat4| {
		Affine2::from_cols_array(&[
			m.x_axis.x, m.x_axis.y, m.y_axis.x, m.y_axis.y, m.w_axis.x, m.w_axis.y,
		])
	};
	let authored = geometry::transform(style, vp[0], vp[1])
		.map_or_else(|| attrs::transform(doc.node(node)), affine);
	if matches!(style.get(Property::StencilFollow), Value::Follow(Some(_))) {
		let origin = geometry::origin(style, Property::TransformOrigin, vp[0], vp[1]);
		affine(doc.follow.transform(node, origin)) * authored
	} else {
		authored
	}
}

/// Uniform scale factor of `m` (stroke widths, blur radii).
fn scale_of(m: &Affine2) -> f32 {
	m.matrix2.determinant().abs().sqrt()
}

/// Whether `m` keeps axis-aligned rectangles axis-aligned.
fn axis_aligned(m: &Affine2) -> bool {
	m.matrix2.x_axis.y.abs() < 1e-6 && m.matrix2.y_axis.x.abs() < 1e-6
}

/// Whether `m` maps circles to circles.
fn similarity(m: &Affine2) -> bool {
	let (x, y) = (m.matrix2.x_axis, m.matrix2.y_axis);
	let (lx, ly) = (x.length(), y.length());
	(lx - ly).abs() <= 1e-4 * lx.max(ly) && x.dot(y).abs() <= 1e-4 * lx * ly
}

/// `m` as a 3D matrix (layer transforms).
#[cfg_attr(
	target_arch = "wasm32",
	expect(
		clippy::missing_const_for_fn,
		reason = "glam's SIMD constructors are const only on wasm32"
	)
)]
fn mat4(m: &Affine2) -> Mat4 {
	Mat4::from_cols(
		Vec4::new(m.matrix2.x_axis.x, m.matrix2.x_axis.y, 0.0, 0.0),
		Vec4::new(m.matrix2.y_axis.x, m.matrix2.y_axis.y, 0.0, 0.0),
		Vec4::Z,
		Vec4::new(m.translation.x, m.translation.y, 0.0, 1.0),
	)
}

/// `[min, max]` as a rect.
fn to_rect([lo, hi]: [Vec2; 2]) -> gfx::Rect {
	gfx::Rect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y)
}

/// Union of optional bounds.
fn union(a: Option<[Vec2; 2]>, b: Option<[Vec2; 2]>) -> Option<[Vec2; 2]> {
	match (a, b) {
		(Some([a0, a1]), Some([b0, b1])) => Some([a0.min(b0), a1.max(b1)]),
		(a, None) => a,
		(None, b) => b,
	}
}

/// Bounds of the unit square (or any rect) under `m`.
fn map_bounds(m: &Affine2, [lo, hi]: [Vec2; 2]) -> [Vec2; 2] {
	let pts = [lo, Vec2::new(hi.x, lo.y), hi, Vec2::new(lo.x, hi.y)].map(|p| m.transform_point2(p));
	let mut out = [pts[0], pts[0]];
	for p in pts {
		out = [out[0].min(p), out[1].max(p)];
	}
	out
}

/// Paints one node with parent user space `parent` → scene, under `mask`.
fn paint_node(cx: &mut Cx<'_, '_>, node: NodeId, parent: Affine2, mask: Option<&MaskRef>) {
	let doc = cx.e.doc;
	let n = doc.node(node);
	let Some(tag) = n.tag() else {
		return;
	};
	if !renders(tag) {
		return;
	}
	let style = &*n.style.computed;
	if convert::display_none(style) {
		return;
	}
	let m = parent * local_transform(doc, node, style, cx.vp);
	if m.matrix2.determinant().abs() < 1e-12 {
		return;
	}
	let opacity = convert::opacity(style);
	if opacity <= 0.0 {
		return;
	}
	let filtered = convert::has_filters(style, Property::Filter)
		|| convert::has_filters(style, Property::BackdropFilter);
	let clipped = matches!(style.get(Property::ClipPath), Value::ClipInset(_));
	// Glyphs and clips cannot rotate: such elements draw in their own space.
	let space = super::native::local_space(style)
		|| convert::has_filters(style, Property::BackdropFilter)
		|| (!axis_aligned(&m) && (tag == Tag::Text || clipped));
	let inner = if space { Affine2::IDENTITY } else { m };
	let shape = tag != Tag::G;
	let count = u8::from(paints(style, Property::Fill))
		+ u8::from(tag != Tag::Text && paints(style, Property::Stroke));
	let fold = !filtered && (opacity >= 1.0 || (shape && count <= 1));
	let layer = space || !fold;
	if layer {
		let Some(bounds) = source_extent(doc, node, inner, cx.vp, true, &mut cx.sc) else {
			return;
		};
		let mut l = gfx::Layer::new(to_rect(bounds).outset(1.0));
		if space {
			l.transform = mat4(&m);
		}
		l.opacity = opacity;
		super::native::filters(
			cx.e,
			node,
			style,
			Property::Filter,
			cx.vp[0],
			cx.vp[1],
			l.bounds,
			&mut l.filters,
		);
		l.shape = super::native::layer_shape(cx.e, node, style, cx.vp[0], cx.vp[1]);
		if !convert::hidden(style) {
			let border = gfx::Rect::new(0.0, 0.0, cx.vp[0], cx.vp[1]);
			super::native::filters(
				cx.e,
				node,
				style,
				Property::BackdropFilter,
				cx.vp[0],
				cx.vp[1],
				border,
				&mut l.backdrop,
			);
			if !l.backdrop.is_empty() {
				l.backdrop_shape = Some((border, convert::radii(style, cx.vp[0], cx.vp[1])));
			}
		}
		let k = scale_of(&inner);
		for f in &mut l.filters {
			match f {
				gfx::Filter::Blur(s) => *s *= k,
				gfx::Filter::DropShadow { offset, sigma, .. } => {
					*sigma *= k;
					offset[0] *= k;
					offset[1] *= k;
				},
				_ => {},
			}
		}
		cx.e.scene.push_layer(l);
	}
	let saved_limit = cx.limit;
	if space {
		cx.limit = None;
	}
	let clip = clipped
		.then(|| {
			let bbox = content_extent(doc, node, Affine2::IDENTITY, cx.vp, false, &mut cx.sc)?;
			let [lo, hi] = bbox;
			let (r, _) = geometry::clip_path(style, lo.to_array(), hi.x - lo.x, hi.y - lo.y)?;
			let b = map_bounds(&inner, [Vec2::new(r.x, r.y), Vec2::new(r.right(), r.bottom())]);
			Some(to_rect(b))
		})
		.flatten();
	if let Some(r) = clip {
		cx.e.scene.push_clip(r, gfx::Radii::ZERO);
	}
	let own = resolve_mask(doc, cx.root, node, inner, cx.vp, &mut cx.sc);
	let mask = if space {
		own.as_ref()
	} else {
		own.as_ref().or(mask)
	};
	let alpha = if layer { 1.0 } else { opacity };
	match tag {
		Tag::G => {
			for &c in &n.children {
				paint_node(cx, c, inner, mask);
			}
		},
		Tag::Text => paint_text(cx, node, inner, alpha),
		_ => paint_shape(cx, node, tag, inner, alpha, mask),
	}
	if clip.is_some() {
		cx.e.scene.pop_clip();
	}
	cx.limit = saved_limit;
	if layer {
		cx.e.scene.pop_layer();
	}
}

/// Whether paint property `p` (`fill` / `stroke`) is not `none`.
fn paints(style: &ComputedStyle, p: Property) -> bool {
	!matches!(style.get(p), Value::Keyword(Keyword::None))
}

// ---------------------------------------------------------------------------
// Geometry

/// Reusable geometry scratch for extent and hit queries.
#[derive(Default)]
struct Scratch {
	/// Outline.
	path:  Path,
	/// Flattened outline.
	lines: Polylines,
}

/// The shape geometry of `n` in user space; `Outline` shapes are written to
/// `path`. `None` for non-shapes and degenerate shapes.
fn shape(
	n: &Node,
	tag: Tag,
	style: &ComputedStyle,
	vp: [f32; 2],
	path: &mut Path,
) -> Option<Shape> {
	let fs = style.font_size();
	let [w, h] = vp;
	let diag = (w.hypot(h)) / std::f32::consts::SQRT_2;
	let len = |name: &str, basis: f32| attrs::length(n, name, basis, fs).unwrap_or(0.0);
	path.clear();
	match tag {
		Tag::Circle => {
			let r = len("r", diag);
			(r > 0.0).then(|| Shape::Circle { c: Vec2::new(len("cx", w), len("cy", h)), r })
		},
		Tag::Rect => {
			let s = Vec2::new(len("width", w), len("height", h));
			if s.x <= 0.0 || s.y <= 0.0 {
				return None;
			}
			let rx = style.px_opt(Property::Rx, w).filter(|v| *v > 0.0);
			let ry = style.px_opt(Property::Ry, h).filter(|v| *v > 0.0);
			let (rx, ry) = match (rx, ry) {
				(Some(x), Some(y)) => (x, y),
				(Some(x), None) => (x, x),
				(None, Some(y)) => (y, y),
				(None, None) => (0.0, 0.0),
			};
			let rr = Vec2::new(rx.min(s.x * 0.5), ry.min(s.y * 0.5));
			Some(Shape::Rect { p: Vec2::new(len("x", w), len("y", h)), s, rr })
		},
		Tag::Line => {
			path
				.segs
				.push(path::Seg::Move(Vec2::new(len("x1", w), len("y1", h))));
			path
				.segs
				.push(path::Seg::Line(Vec2::new(len("x2", w), len("y2", h))));
			Some(Shape::Outline)
		},
		Tag::Path => {
			path.parse(&attrs::text(n, "d")?);
			(!path.segs.is_empty()).then_some(Shape::Outline)
		},
		_ => None,
	}
}

/// Writes `shape`'s outline to `path` (already there for `Outline`).
fn outline(shape: Shape, path: &mut Path) {
	match shape {
		Shape::Circle { c, r } => {
			path.clear();
			path.ellipse(c, r, r);
		},
		Shape::Rect { p, s, rr } => {
			path.clear();
			path.rect(p.x, p.y, s.x, s.y, rr.x, rr.y);
		},
		Shape::Outline => {},
	}
}

/// `stroke-width` in user units (percentages of the normalized diagonal).
fn stroke_width(style: &ComputedStyle, vp: [f32; 2]) -> f32 {
	let diag = vp[0].hypot(vp[1]) / std::f32::consts::SQRT_2;
	style
		.px_opt(Property::StrokeWidth, diag)
		.unwrap_or(1.0)
		.max(0.0)
}

/// Extent of `node` (its transform applied to `parent`): ink (with stroke and
/// filter outsets, control-point hulls) or the geometry bounding box.
fn node_extent(
	doc: &Document,
	node: NodeId,
	parent: Affine2,
	vp: [f32; 2],
	ink: bool,
	sc: &mut Scratch,
) -> Option<[Vec2; 2]> {
	let n = doc.node(node);
	let tag = n.tag()?;
	if !renders(tag) || convert::display_none(&n.style.computed) {
		return None;
	}
	let m = parent * local_transform(doc, node, &n.style.computed, vp);
	content_extent(doc, node, m, vp, ink, sc)
}

/// Extent after this node's filters, conservatively mapped through user space.
fn content_extent(
	doc: &Document,
	node: NodeId,
	m: Affine2,
	vp: [f32; 2],
	ink: bool,
	sc: &mut Scratch,
) -> Option<[Vec2; 2]> {
	let source = source_extent(doc, node, m, vp, ink, sc)?;
	if !ink {
		return Some(source);
	}
	let local = map_bounds(&m.inverse(), source);
	let filtered =
		super::native::filter_bounds(&doc.node(node).style.computed, vp[0], vp[1], to_rect(local));
	Some(map_bounds(&m, [
		Vec2::new(filtered.x, filtered.y),
		Vec2::new(filtered.right(), filtered.bottom()),
	]))
}

/// Content before this node's filters; descendant filter output is included.
fn source_extent(
	doc: &Document,
	node: NodeId,
	m: Affine2,
	vp: [f32; 2],
	ink: bool,
	sc: &mut Scratch,
) -> Option<[Vec2; 2]> {
	let n = doc.node(node);
	let tag = n.tag()?;
	let style = &*n.style.computed;
	let k = scale_of(&m);
	let out = match tag {
		Tag::G => {
			let mut out = None;
			for &c in &n.children {
				out = union(out, node_extent(doc, c, m, vp, ink, sc));
			}
			out
		},
		Tag::Text => {
			// The box measured at the last paint (outside paint builds), else a
			// generous estimate.
			let [lo, hi] = if let Some(r) = doc.paint.caches.texts.get(&node) {
				[Vec2::new(r.x, r.y), Vec2::new(r.right(), r.bottom())]
			} else {
				let (origin, size, width) = text_estimate(doc, n, style, vp);
				[
					Vec2::new(origin.x - width, origin.y - size * 1.2),
					Vec2::new(origin.x + width, origin.y + size * 0.5),
				]
			};
			Some(map_bounds(&m, [lo, hi]))
		},
		_ => {
			let s = shape(n, tag, style, vp, &mut sc.path)?;
			outline(s, &mut sc.path);
			sc.path.transform(&m);
			let b = if ink {
				sc.path.hull()
			} else {
				sc.path.bounds()
			}?;
			let hw = if ink && paints(style, Property::Stroke) {
				let square = style.is(Property::StrokeLinecap, Keyword::Square);
				stroke_width(style, vp)
					* k
					* if square {
						std::f32::consts::FRAC_1_SQRT_2
					} else {
						0.5
					}
			} else {
				0.0
			};
			Some([b[0] - Vec2::splat(hw), b[1] + Vec2::splat(hw)])
		},
	}?;
	if ink && let Some(shape) = super::native::source_bounds(style, vp[0], vp[1]) {
		let shape =
			map_bounds(&m, [Vec2::new(shape.x, shape.y), Vec2::new(shape.right(), shape.bottom())]);
		return Some([out[0].min(shape[0]), out[1].max(shape[1])]);
	}
	Some(out)
}

/// Text origin, font size and a generous width estimate (without shaping)
/// for extents.
fn text_estimate(
	doc: &Document,
	n: &Node,
	style: &ComputedStyle,
	vp: [f32; 2],
) -> (Vec2, f32, f32) {
	let fs = style.font_size();
	let origin = Vec2::new(
		first_length(n, "x", vp[0], fs).unwrap_or(0.0),
		first_length(n, "y", vp[1], fs).unwrap_or(0.0),
	);
	let chars = text_of(doc, n).chars().count();
	#[expect(clippy::cast_precision_loss, reason = "text lengths are small")]
	let width = chars as f32 * fs;
	(origin, fs, width)
}

/// The first length of a list attribute (`x="10 20"` → 10).
fn first_length(n: &Node, name: &str, basis: f32, fs: f32) -> Option<f32> {
	let t = attrs::text(n, name)?;
	let first = t
		.split(|c: char| c == ',' || c.is_ascii_whitespace())
		.find(|s| !s.is_empty())?;
	attrs::parse_length(first, basis, fs)
}

/// A `text` element's content with white space collapsed and trimmed.
fn text_of(doc: &Document, n: &Node) -> String {
	let mut out = String::new();
	for &c in &n.children {
		if let crate::NodeKind::Text(t) = &doc.node(c).kind {
			for word in t.split_ascii_whitespace() {
				if !out.is_empty() {
					out.push(' ');
				}
				out.push_str(word);
			}
		}
	}
	out
}

/// Finds the element with `id` in `root`'s subtree.
fn find_id(doc: &Document, root: NodeId, id: &str) -> Option<NodeId> {
	let id_atom = crate::Atom::new("id");
	let mut stack: smallvec::SmallVec<[NodeId; 32]> = smallvec::smallvec![root];
	while let Some(at) = stack.pop() {
		let n = doc.node(at);
		if n
			.attr(id_atom)
			.and_then(crate::AttrValue::text)
			.is_some_and(|t| t == id)
		{
			return Some(at);
		}
		stack.extend(n.children.iter().rev().copied());
	}
	None
}

// ---------------------------------------------------------------------------
// Paint servers

/// The paint of `fill`/`stroke` (`p`) with its opacity property `op`, times
/// `alpha`, in scene coordinates; `bbox` is the user-space geometry bounds
/// (`objectBoundingBox` gradients), `m` user → scene.
#[expect(clippy::too_many_arguments, reason = "paint resolution inputs")]
fn paint_of(
	doc: &Document,
	root: NodeId,
	style: &ComputedStyle,
	p: Property,
	op: Property,
	alpha: f32,
	bbox: Option<[Vec2; 2]>,
	m: &Affine2,
	vp: [f32; 2],
) -> Option<gfx::Paint> {
	let a = alpha * style.number(op).unwrap_or(1.0).clamp(0.0, 1.0);
	match style.get(p) {
		Value::Keyword(Keyword::None) => None,
		Value::Url(url) => {
			let id = attrs::url_id(url).unwrap_or_else(|| url.trim_start_matches('#'));
			let grad = find_id(doc, root, id)?;
			gradient(doc, grad, a, bbox, m, vp)
		},
		_ => {
			let c = style.color(p).fade(a);
			(c.a() > 0.0).then_some(gfx::Paint::Solid(c))
		},
	}
}

/// A `linearGradient` element as a scene-space paint.
fn gradient(
	doc: &Document,
	grad: NodeId,
	alpha: f32,
	bbox: Option<[Vec2; 2]>,
	m: &Affine2,
	vp: [f32; 2],
) -> Option<gfx::Paint> {
	let g = doc.node(grad);
	if g.tag() != Some(Tag::LinearGradient) {
		return None;
	}
	let mut stops = Vec::new();
	let mut last = 0.0f32;
	for &c in &g.children {
		let s = doc.node(c);
		if s.tag() != Some(Tag::Stop) || convert::display_none(&s.style.computed) {
			continue;
		}
		let offset = attrs::fraction(s, "offset")
			.unwrap_or(0.0)
			.clamp(0.0, 1.0)
			.max(last);
		last = offset;
		let st = &*s.style.computed;
		let so = st
			.number(Property::StopOpacity)
			.unwrap_or(1.0)
			.clamp(0.0, 1.0);
		let color = st.color(Property::StopColor).fade(so * alpha);
		stops.push(gfx::Stop { offset, color });
	}
	match stops.as_slice() {
		[] => return None,
		[only] => return Some(gfx::Paint::Solid(only.color)),
		_ => {},
	}
	let stops = unpremultiplied(stops);
	let user = attrs::text(g, "gradientUnits").is_some_and(|u| u == "userSpaceOnUse");
	let gt = attrs::transform_named(g, "gradientTransform");
	let (space, p1, p2) = if user {
		let fs = g.style.computed.font_size();
		let l = |name: &str, basis: f32, default: f32| {
			attrs::length(g, name, basis, fs).unwrap_or(default)
		};
		let p1 = Vec2::new(l("x1", vp[0], 0.0), l("y1", vp[1], 0.0));
		let p2 = Vec2::new(l("x2", vp[0], vp[0]), l("y2", vp[1], 0.0));
		(*m * gt, p1, p2)
	} else {
		let [lo, hi] = bbox?;
		let size = hi - lo;
		if size.x <= 0.0 || size.y <= 0.0 {
			return None;
		}
		let bb = Affine2::from_cols_array(&[size.x, 0.0, 0.0, size.y, lo.x, lo.y]);
		let f = |name: &str, default: f32| attrs::fraction(g, name).unwrap_or(default);
		(*m * bb * gt, Vec2::new(f("x1", 0.0), f("y1", 0.0)), Vec2::new(f("x2", 1.0), f("y2", 0.0)))
	};
	let d = p2 - p1;
	let len2 = d.length_squared();
	if len2 <= 0.0 {
		return stops.last().map(|s| gfx::Paint::Solid(s.color));
	}
	// Gradient position t(q) = (q - p1)·d / |d|² in gradient space; in scene
	// space the gradient normal is A⁻ᵀ d / |d|², exact under any affine map.
	let a = space.matrix2;
	if a.determinant().abs() < 1e-12 {
		return None;
	}
	let normal = a.inverse().transpose() * (d / len2);
	let start = space.transform_point2(p1);
	let end = start + normal / normal.length_squared();
	Some(gfx::Paint::Linear(gfx::LinearGradient {
		start: start.to_array(),
		end: end.to_array(),
		stops,
		repeating: false,
		tile: None,
	}))
}

/// Stops approximating interpolation of straight-alpha colors (SVG gradients
/// in Blink) on the renderer's premultiplied interpolation: intervals whose
/// alpha changes get intermediate stops.
fn unpremultiplied(stops: Vec<gfx::Stop>) -> Vec<gfx::Stop> {
	const STEPS: u8 = 8;
	if stops
		.windows(2)
		.all(|w| (w[0].color.a() - w[1].color.a()).abs() < 0.01)
	{
		return stops;
	}
	let mut out = Vec::with_capacity(stops.len() * usize::from(STEPS));
	for w in stops.windows(2) {
		let (a, b) = (w[0], w[1]);
		out.push(a);
		if (a.color.a() - b.color.a()).abs() < 0.01 || b.offset <= a.offset {
			continue;
		}
		for i in 1..STEPS {
			let t = f32::from(i) / f32::from(STEPS);
			let l = |x: f32, y: f32| (y - x).mul_add(t, x);
			let (ca, cb) = (a.color, b.color);
			out.push(gfx::Stop {
				offset: l(a.offset, b.offset),
				color:  Rgba::new(
					l(ca.r(), cb.r()),
					l(ca.g(), cb.g()),
					l(ca.b(), cb.b()),
					l(ca.a(), cb.a()),
				),
			});
		}
	}
	out.extend(stops.last().copied());
	out
}

/// `paint` with gradient geometry made relative to `rect`'s top-left (the
/// convention of rect primitives).
fn relative(paint: &gfx::Paint, rect: gfx::Rect) -> gfx::Paint {
	match paint {
		gfx::Paint::Linear(g) => {
			let mut g = g.clone();
			g.start = [g.start[0] - rect.x, g.start[1] - rect.y];
			g.end = [g.end[0] - rect.x, g.end[1] - rect.y];
			gfx::Paint::Linear(g)
		},
		other => other.clone(),
	}
}

// ---------------------------------------------------------------------------
// Masks

/// Resolves `target`'s `mask="url(#id)"` for its user space `m`.
fn resolve_mask(
	doc: &Document,
	root: NodeId,
	target: NodeId,
	m: Affine2,
	vp: [f32; 2],
	sc: &mut Scratch,
) -> Option<MaskRef> {
	let text = attrs::text(doc.node(target), "mask")?;
	let id = attrs::url_id(&text)?;
	let node = find_id(doc, root, id)?;
	let mk = doc.node(node);
	if mk.tag() != Some(Tag::Mask) {
		return None;
	}
	let user_region = attrs::text(mk, "maskUnits").is_some_and(|u| u == "userSpaceOnUse");
	let bbox_content = attrs::text(mk, "maskContentUnits").is_some_and(|u| u == "objectBoundingBox");
	let mut bbox = || -> Option<Affine2> {
		let [lo, hi] = content_extent(doc, target, Affine2::IDENTITY, vp, false, sc)?;
		let s = hi - lo;
		(s.x > 0.0 && s.y > 0.0).then(|| Affine2::from_cols_array(&[s.x, 0.0, 0.0, s.y, lo.x, lo.y]))
	};
	let fs = mk.style.computed.font_size();
	let region = if user_region {
		let l = |name: &str, basis: f32, default: f32| {
			attrs::length(mk, name, basis, fs).unwrap_or(default)
		};
		let (x, y) = (l("x", vp[0], -0.1 * vp[0]), l("y", vp[1], -0.1 * vp[1]));
		let (w, h) = (l("width", vp[0], 1.2 * vp[0]), l("height", vp[1], 1.2 * vp[1]));
		m * Affine2::from_cols_array(&[w, 0.0, 0.0, h, x, y])
	} else {
		let f = |name: &str, default: f32| attrs::fraction(mk, name).unwrap_or(default);
		m * bbox()?
			* Affine2::from_cols_array(&[
				f("width", 1.2),
				0.0,
				0.0,
				f("height", 1.2),
				f("x", -0.1),
				f("y", -0.1),
			])
	};
	let content = if bbox_content { m * bbox()? } else { m };
	let bounds = to_rect(map_bounds(&region, [Vec2::ZERO, Vec2::ONE]));
	let mut h = FxHasher::default();
	node.hash(&mut h);
	mk.paint.generation.hash(&mut h);
	for v in content
		.to_cols_array()
		.iter()
		.chain(&region.to_cols_array())
	{
		v.to_bits().hash(&mut h);
	}
	Some(MaskRef { node, content, region, bounds, key: h.finish() })
}

/// Multiplies the coverage in `pix` (device px, top-left at scene-space
/// `origin`, `scale` device px per scene px) by the luminance of `mask`.
fn apply_mask(
	doc: &Document,
	mask: &MaskRef,
	vp: [f32; 2],
	origin: Vec2,
	scale: f32,
	pix: &mut tiny_skia::PixmapMut<'_>,
) {
	MASK_SCRATCH.with_borrow_mut(|MaskScratch { lum, clip, sc }| {
		let (w, h) = (pix.width(), pix.height());
		lum.clear();
		lum.resize(w as usize * h as usize * 4, 0);
		let Some(mut lum) = tiny_skia::PixmapMut::from_bytes(lum, w, h) else {
			return;
		};
		if clip
			.as_ref()
			.is_some_and(|c| c.width() == w && c.height() == h)
		{
			if let Some(c) = clip.as_mut() {
				c.clear();
			}
		} else {
			*clip = tiny_skia::Mask::new(w, h);
		}
		let dev = Affine2::from_scale(Vec2::splat(scale)) * Affine2::from_translation(-origin);
		if let Some(clip) = clip.as_mut() {
			sc.path.clear();
			sc.path.rect(0.0, 0.0, 1.0, 1.0, 0.0, 0.0);
			sc.path.transform(&(dev * mask.region));
			if let Some(sp) = skia_path(&sc.path) {
				clip.fill_path(
					&sp,
					tiny_skia::FillRule::Winding,
					true,
					tiny_skia::Transform::identity(),
				);
			}
		}
		let content = dev * mask.content;
		for &c in &doc.node(mask.node).children {
			raster_node(doc, c, content, vp, 1.0, &mut lum, clip.as_ref(), sc);
		}
		let lum = bytemuck::cast_slice::<u8, PremulRgba8>(lum.data_mut());
		let pixels = bytemuck::cast_slice_mut::<u8, PremulRgba8>(pix.data_mut());
		for (px, &PremulRgba8([r, g, b, _])) in pixels.iter_mut().zip(lum) {
			// SVG `luminanceToAlpha` of premultiplied sRGB (alpha already
			// applied).
			let y = 0.2125 * f32::from(r) + 0.7154 * f32::from(g) + 0.0721 * f32::from(b);
			#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0..=255")]
			let v = (f32::from(px.0[3]) * y / 255.0).round().clamp(0.0, 255.0) as u8;
			*px = PremulRgba8([v; 4]);
		}
	});
}

/// Rasterizes mask content node `node` (solid paints; gradients use their
/// last stop) with user → device `parent`.
#[expect(clippy::too_many_arguments, reason = "recursive raster state")]
fn raster_node(
	doc: &Document,
	node: NodeId,
	parent: Affine2,
	vp: [f32; 2],
	alpha: f32,
	pix: &mut tiny_skia::PixmapMut<'_>,
	clip: Option<&tiny_skia::Mask>,
	sc: &mut Scratch,
) {
	let n = doc.node(node);
	let Some(tag) = n.tag() else {
		return;
	};
	let style = &*n.style.computed;
	if !renders(tag) || tag == Tag::Text || convert::display_none(style) {
		return;
	}
	let m = parent * local_transform(doc, node, style, vp);
	let alpha = alpha * convert::opacity(style);
	if tag == Tag::G {
		for &c in &n.children {
			raster_node(doc, c, m, vp, alpha, pix, clip, sc);
		}
		return;
	}
	if convert::hidden(style) {
		return;
	}
	let Some(s) = shape(n, tag, style, vp, &mut sc.path) else {
		return;
	};
	outline(s, &mut sc.path);
	let bbox = sc.path.bounds();
	sc.path.transform(&m);
	let Some(sp) = skia_path(&sc.path) else {
		return;
	};
	let solid = |p: Property, op: Property| -> Option<tiny_skia::Color> {
		let paint = paint_of(doc, doc.root(), style, p, op, alpha, bbox, &m, vp)?;
		let c = match paint {
			gfx::Paint::Solid(c) => c,
			gfx::Paint::Linear(g) => g.stops.last()?.color,
			gfx::Paint::Radial(g) => g.stops.last()?.color,
			gfx::Paint::ColorField(g) => g.anchors.last()?.color,
			gfx::Paint::Mesh(g) => g.vertices.last()?.color,
			gfx::Paint::Perimeter(g) => g.stops.last()?.color,
		};
		tiny_skia::Color::from_rgba(c.r(), c.g(), c.b(), c.a())
	};
	if tag != Tag::Line
		&& has_area(&sp)
		&& let Some(c) = solid(Property::Fill, Property::FillOpacity)
	{
		let mut paint = tiny_skia::Paint::default();
		paint.set_color(c);
		pix.fill_path(&sp, &paint, fill_rule(n), tiny_skia::Transform::identity(), clip);
	}
	if let Some(c) = solid(Property::Stroke, Property::StrokeOpacity) {
		let mut paint = tiny_skia::Paint::default();
		paint.set_color(c);
		let k = scale_of(&m);
		sc.path.flatten(0.25, &mut sc.lines);
		let stroke = skia_stroke(n, style, vp, k, sc.lines.length());
		pix.stroke_path(&sp, &paint, &stroke, tiny_skia::Transform::identity(), clip);
	}
}

/// `fill-rule` from the attribute (`evenodd` / default `nonzero`).
fn fill_rule(n: &Node) -> tiny_skia::FillRule {
	if attrs::text(n, "fill-rule").is_some_and(|r| r == "evenodd") {
		tiny_skia::FillRule::EvenOdd
	} else {
		tiny_skia::FillRule::Winding
	}
}

/// Whether filling `p` (device px) can cover anything: a path nearly zero
/// wide or tall (a horizontal or vertical line, a point) fills nothing, as in
/// Chrome and resvg, and tiny-skia refuses it with a warning.
fn has_area(p: &tiny_skia::Path) -> bool {
	let b = p.bounds();
	b.width() > NEARLY_ZERO_PX && b.height() > NEARLY_ZERO_PX
}

/// The tiny-skia path of `p` (already in device px).
fn skia_path(p: &Path) -> Option<tiny_skia::Path> {
	let mut b = tiny_skia::PathBuilder::new();
	for seg in &p.segs {
		match *seg {
			path::Seg::Move(a) => b.move_to(a.x, a.y),
			path::Seg::Line(a) => b.line_to(a.x, a.y),
			path::Seg::Quad(a, c) => b.quad_to(a.x, a.y, c.x, c.y),
			path::Seg::Cubic(a, c, d) => b.cubic_to(a.x, a.y, c.x, c.y, d.x, d.y),
			path::Seg::Close => b.close(),
		}
	}
	b.finish()
}

/// A tiny-skia stroke for `n` with scale `k` (user → device) and the
/// device-space outline length `len` (for `pathLength`).
fn skia_stroke(
	n: &Node,
	style: &ComputedStyle,
	vp: [f32; 2],
	k: f32,
	len: f32,
) -> tiny_skia::Stroke {
	let mut s = tiny_skia::Stroke {
		width: stroke_width(style, vp) * k,
		miter_limit: style.number(Property::StrokeMiterlimit).unwrap_or(4.0),
		..tiny_skia::Stroke::default()
	};
	s.line_cap = match style.keyword(Property::StrokeLinecap) {
		Some(Keyword::Round) => tiny_skia::LineCap::Round,
		Some(Keyword::Square) => tiny_skia::LineCap::Square,
		_ => tiny_skia::LineCap::Butt,
	};
	s.line_join = match style.keyword(Property::StrokeLinejoin) {
		Some(Keyword::Round) => tiny_skia::LineJoin::Round,
		Some(Keyword::Bevel) => tiny_skia::LineJoin::Bevel,
		_ => tiny_skia::LineJoin::Miter,
	};
	if let Some((pattern, offset)) = dashes(n, style, vp, len, k) {
		s.dash = tiny_skia::StrokeDash::new(pattern, offset);
	}
	s
}

/// The dash pattern and offset of `n` in output units: `len` is the outline
/// length in output units and `k` the user → output scale (`pathLength`
/// rescales user units to the outline). `None` for solid strokes.
fn dashes(
	n: &Node,
	style: &ComputedStyle,
	vp: [f32; 2],
	len: f32,
	k: f32,
) -> Option<(Vec<f32>, f32)> {
	let Value::Dashes(list) = style.get(Property::StrokeDasharray) else {
		return None;
	};
	let diag = vp[0].hypot(vp[1]) / std::f32::consts::SQRT_2;
	let cx = style.length_context(diag);
	let unit = match attrs::number(n, "pathLength") {
		Some(pl) if pl > 0.0 => len / pl,
		_ => k,
	};
	let mut pattern: Vec<f32> = list
		.iter()
		.map(|l: &Length| l.resolve(&cx) * unit)
		.collect();
	if pattern.iter().any(|v| *v < 0.0 || !v.is_finite()) || pattern.iter().sum::<f32>() <= 0.0 {
		return None;
	}
	if pattern.len() % 2 == 1 {
		pattern.extend_from_within(..);
	}
	let offset = style
		.px_opt(Property::StrokeDashoffset, diag)
		.unwrap_or(0.0)
		* unit;
	Some((pattern, offset))
}

// ---------------------------------------------------------------------------
// Shapes

/// Paints a `path`/`circle`/`line`/`rect` with user → scene `m`, paint alpha
/// `alpha` (folded opacity), under `mask`.
fn paint_shape(
	cx: &mut Cx<'_, '_>,
	node: NodeId,
	tag: Tag,
	m: Affine2,
	alpha: f32,
	mask: Option<&MaskRef>,
) {
	let doc = cx.e.doc;
	let n = doc.node(node);
	let style = &*n.style.computed;
	if convert::hidden(style) {
		return;
	}
	let Some(s) = shape(n, tag, style, cx.vp, &mut cx.path) else {
		return;
	};
	let bbox = match s {
		Shape::Circle { c, r } => Some([c - Vec2::splat(r), c + Vec2::splat(r)]),
		Shape::Rect { p, s, .. } => Some([p, p + s]),
		Shape::Outline => cx.path.bounds(),
	};
	let fill = if tag == Tag::Line {
		None
	} else {
		paint_of(doc, cx.root, style, Property::Fill, Property::FillOpacity, alpha, bbox, &m, cx.vp)
	};
	let stroke = paint_of(
		doc,
		cx.root,
		style,
		Property::Stroke,
		Property::StrokeOpacity,
		alpha,
		bbox,
		&m,
		cx.vp,
	)
	.filter(|_| stroke_width(style, cx.vp) > 0.0);
	// The fill maps an `Outline` in `cx.path` to scene and device space in
	// place; the stroke needs the user-space outline again.
	let keep = fill.is_some() && stroke.is_some() && matches!(s, Shape::Outline);
	if let Some(paint) = fill {
		if keep {
			cx.user.segs.clone_from(&cx.path.segs);
		}
		fill_shape(cx, node, s, &m, &paint, mask);
	}
	if let Some(paint) = stroke {
		if keep {
			std::mem::swap(&mut cx.path, &mut cx.user);
		}
		stroke_shape(cx, node, style, s, &m, &paint, mask);
	}
}

/// Fills `shape`: rounded-rect primitives for circles and axis-aligned rects,
/// a cached A8 coverage raster otherwise (and under masks).
fn fill_shape(
	cx: &mut Cx<'_, '_>,
	node: NodeId,
	s: Shape,
	m: &Affine2,
	paint: &gfx::Paint,
	mask: Option<&MaskRef>,
) {
	if mask.is_none() {
		match s {
			Shape::Circle { c, r } if similarity(m) => {
				let c = m.transform_point2(c);
				let r = r * scale_of(m);
				let rect = gfx::Rect::new(c.x - r, c.y - r, 2.0 * r, 2.0 * r);
				cx.e
					.scene
					.fill(rect, gfx::Radii::all(r), &relative(paint, rect));
				return;
			},
			Shape::Rect { p, s, rr } if axis_aligned(m) => {
				let rect = to_rect(map_bounds(m, [p, p + s]));
				let r = [rr.x * m.matrix2.x_axis.x.abs(), rr.y * m.matrix2.y_axis.y.abs()];
				let radii = gfx::Radii { tl: r, tr: r, br: r, bl: r };
				cx.e.scene.fill(rect, radii, &relative(paint, rect));
				return;
			},
			_ => {},
		}
	}
	outline(s, &mut cx.path);
	cx.path.transform(m);
	let rule = fill_rule(cx.e.doc.node(node));
	raster(cx, slot(node, 0), paint, mask, rule, None, 0);
}

/// The raster cache site of `node`'s fill (`role` 0) or stroke (1).
fn slot(node: NodeId, role: u64) -> u64 {
	(node.data().as_ffi() << 1) | role
}

/// Rasterizes `cx.path` (scene space) as coverage — filled with `rule`, or
/// stroked with `stroke` (device units, its parameters hashed into
/// `stroke_key`) — times `mask`, and paints it with `paint`. The raster is
/// cached per drawing site `slot` and replaced when its content changes. A
/// fill without area ([`has_area`]) paints nothing.
fn raster(
	cx: &mut Cx<'_, '_>,
	slot: u64,
	paint: &gfx::Paint,
	mask: Option<&MaskRef>,
	rule: tiny_skia::FillRule,
	stroke: Option<&tiny_skia::Stroke>,
	stroke_key: u64,
) {
	let scale = cx.e.scale;
	let Some([lo, hi]) = cx.path.hull() else {
		return;
	};
	let pad =
		stroke.map_or(1.0, |s| s.width.mul_add(0.5, 1.0) * s.miter_limit.clamp(1.0, 4.0)) / scale;
	let mut area = to_rect([lo, hi]).outset(pad);
	if let Some(limit) = cx.limit {
		area = area.intersect(&limit);
	}
	if let Some(mask) = mask {
		area = area.intersect(&mask.bounds);
	}
	if area.is_empty() {
		return;
	}
	let x0 = (area.x * scale).floor();
	let y0 = (area.y * scale).floor();
	let x1 = (area.right() * scale).ceil().min(x0 + MAX_RASTER_PX);
	let y1 = (area.bottom() * scale).ceil().min(y0 + MAX_RASTER_PX);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "clamped to 1..=4096"
	)]
	let size = [(x1 - x0).max(1.0) as u32, (y1 - y0).max(1.0) as u32];
	let origin = Vec2::new(x0, y0) / scale;
	// Device-space outline relative to the raster origin.
	let dev = Affine2::from_scale(Vec2::splat(scale)) * Affine2::from_translation(-origin);
	cx.path.transform(&dev);
	let Some(sp) = skia_path(&cx.path) else {
		return;
	};
	if stroke.is_none() && !has_area(&sp) {
		return;
	}
	let mut h = FxHasher::default();
	for seg in &cx.path.segs {
		std::mem::discriminant(seg).hash(&mut h);
		let pts: &[Vec2] = match seg {
			path::Seg::Move(a) | path::Seg::Line(a) => std::slice::from_ref(a),
			path::Seg::Quad(a, b) => &[*a, *b],
			path::Seg::Cubic(a, b, c) => &[*a, *b, *c],
			path::Seg::Close => &[],
		};
		for p in pts {
			#[expect(clippy::cast_possible_truncation, reason = "quantized device coordinates")]
			let q = ((p.x * 16.0).round() as i32, (p.y * 16.0).round() as i32);
			q.hash(&mut h);
		}
	}
	(rule == tiny_skia::FillRule::EvenOdd).hash(&mut h);
	stroke_key.hash(&mut h);
	if let Some(mask) = mask {
		mask.key.hash(&mut h);
		origin.x.to_bits().hash(&mut h);
		origin.y.to_bits().hash(&mut h);
	}
	let key = h.finish();
	let doc = cx.e.doc;
	let vp = cx.vp;
	let draw = |pix: &mut tiny_skia::PixmapMut<'_>| {
		let mut white = tiny_skia::Paint::default();
		white.set_color(tiny_skia::Color::WHITE);
		match stroke {
			Some(s) => pix.stroke_path(&sp, &white, s, tiny_skia::Transform::identity(), None),
			None => pix.fill_path(&sp, &white, rule, tiny_skia::Transform::identity(), None),
		}
		if let Some(mask) = mask {
			apply_mask(doc, mask, vp, origin, scale, pix);
		}
	};
	let e = &mut *cx.e;
	let Some(id) = e
		.masks
		.get_or_replace(slot, key, size, e.frame, e.gpu, e.renderer, &draw)
	else {
		return;
	};
	#[expect(clippy::cast_precision_loss, reason = "raster sizes are small")]
	let rect = gfx::Rect::new(origin.x, origin.y, size[0] as f32 / scale, size[1] as f32 / scale);
	e.scene.mask(rect, id, &relative(paint, rect));
}

/// Strokes `shape`: GPU polylines (or a ring for undashed circles), a
/// coverage raster under masks.
fn stroke_shape(
	cx: &mut Cx<'_, '_>,
	node: NodeId,
	style: &ComputedStyle,
	s: Shape,
	m: &Affine2,
	paint: &gfx::Paint,
	mask: Option<&MaskRef>,
) {
	let n = cx.e.doc.node(node);
	let k = scale_of(m);
	let width = stroke_width(style, cx.vp) * k;
	let dashed = matches!(style.get(Property::StrokeDasharray), Value::Dashes(_));
	if let Shape::Circle { c, r } = s
		&& mask.is_none()
		&& !dashed
		&& similarity(m)
	{
		let c = m.transform_point2(c);
		let outer = r.mul_add(k, width * 0.5);
		let rect = gfx::Rect::new(c.x - outer, c.y - outer, 2.0 * outer, 2.0 * outer);
		cx.e
			.scene
			.ring(rect, gfx::Radii::all(outer), width, &relative(paint, rect));
		return;
	}
	outline(s, &mut cx.path);
	cx.path.transform(m);
	let scale = cx.e.scale;
	cx.path.flatten(TOLERANCE_PX / scale, &mut cx.lines);
	let len = cx.lines.length();
	if mask.is_some() {
		let stroke = skia_stroke(n, style, cx.vp, k * scale, len * scale);
		let mut h = FxHasher::default();
		stroke.width.to_bits().hash(&mut h);
		stroke.miter_limit.to_bits().hash(&mut h);
		style.keyword(Property::StrokeLinecap).hash(&mut h);
		style.keyword(Property::StrokeLinejoin).hash(&mut h);
		if let Some((pattern, offset)) = dashes(n, style, cx.vp, len * scale, k * scale) {
			for v in &pattern {
				v.to_bits().hash(&mut h);
			}
			offset.to_bits().hash(&mut h);
		}
		raster(
			cx,
			slot(node, 1),
			paint,
			mask,
			tiny_skia::FillRule::Winding,
			Some(&stroke),
			h.finish(),
		);
		return;
	}
	let dash = dashes(n, style, cx.vp, len, k).map(|(pattern, offset)| {
		let total: f32 = pattern.iter().sum();
		gfx::Dash { pattern, offset: offset.rem_euclid(total) }
	});
	let cap = style.keyword(Property::StrokeLinecap);
	let round = cap == Some(Keyword::Round);
	let square = cap == Some(Keyword::Square) && dash.is_none();
	let hw = width * 0.5;
	for i in 0..cx.lines.ranges.len() {
		let range = cx.lines.ranges[i];
		cx.points.clear();
		cx.points.extend_from_slice(cx.lines.points(range));
		let pts = &mut cx.points;
		if range.2 {
			// Close the join at the start point with a tiny overlap.
			if let (Some(&a), Some(&b)) = (pts.first(), pts.get(1)) {
				let d = Vec2::from(b) - Vec2::from(a);
				let l = d.length();
				if l > 0.0 {
					pts.push((Vec2::from(a) + d * (1e-3 / scale / l).min(1.0)).to_array());
				}
			}
		} else if square && pts.len() >= 2 {
			extend_end(pts, 0, 1, hw);
			let last = pts.len() - 1;
			extend_end(pts, last, last - 1, hw);
		}
		cx.e
			.scene
			.stroke(&cx.points, width, paint, dash.clone(), round);
	}
}

/// Moves endpoint `i` away from its neighbor `j` by `d` (square caps).
fn extend_end(pts: &mut [[f32; 2]], i: usize, j: usize, d: f32) {
	let a = Vec2::from(pts[i]);
	let dir = (a - Vec2::from(pts[j])).normalize_or_zero();
	pts[i] = (a + dir * d).to_array();
}

// ---------------------------------------------------------------------------
// Text

/// Paints a `text` element's glyphs with axis-aligned user → scene `m`.
fn paint_text(cx: &mut Cx<'_, '_>, node: NodeId, m: Affine2, alpha: f32) {
	let doc = cx.e.doc;
	let n = doc.node(node);
	let style = &*n.style.computed;
	if convert::hidden(style) {
		return;
	}
	let content = text_of(doc, n);
	if content.is_empty() {
		return;
	}
	let k = m.matrix2.y_axis.y.abs();
	let mut ts = style::text_style(style);
	ts.size *= k;
	ts.letter_spacing *= k;
	let items = [txt::InlineItem::Text { text: content, style: ts, span: 0 }];
	let para = txt::layout(cx.e.fonts, &items, None, &txt::ParagraphStyle::default());
	let Some(line) = para.lines.first() else {
		return;
	};
	let fs = style.font_size();
	let x = first_length(n, "x", cx.vp[0], fs).unwrap_or(0.0);
	let y = first_length(n, "y", cx.vp[1], fs).unwrap_or(0.0);
	let anchor = doc
		.inclusive_ancestors(node)
		.take_while(|&a| a != cx.root)
		.find_map(|a| attrs::text(doc.node(a), "text-anchor").map(|t| t.into_owned()));
	let shift = match anchor.as_deref() {
		Some("middle") => -line.width * 0.5,
		Some("end") => -line.width,
		_ => 0.0,
	};
	let o = m.transform_point2(Vec2::new(x, y)) + Vec2::new(shift, 0.0);
	let metrics = cx.e.fonts.metrics(&style::text_style(style));
	let (x0, w) = (x + shift / k.max(1e-6), line.width / k.max(1e-6));
	let bbox = [Vec2::new(x0, y - metrics.ascent), Vec2::new(x0 + w, y + metrics.descent)];
	cx.e.texts.insert(node, to_rect(bbox));
	let Some(paint) = paint_of(
		doc,
		cx.root,
		style,
		Property::Fill,
		Property::FillOpacity,
		alpha,
		Some(bbox),
		&m,
		cx.vp,
	) else {
		return;
	};
	let scale = cx.e.scale;
	let mask = convert::glyph_mask(style, &paint);
	let snapping = style::text_snap(style);
	let e = &mut *cx.e;
	e.glyphs.clear();
	for run in &line.runs {
		let run_glyphs = para.run_glyphs(e.fonts, run, mask, snapping, scale);
		let ox = e.offset[0];
		for glyph in &run.glyphs {
			let (key, pen) = run_glyphs.key(glyph, (o.x + glyph.x) * scale + ox);
			e.glyphs.push(gfx::GlyphInstance {
				key: gfx::GlyphKey(key.0),
				x:   (pen - ox) / scale,
				y:   e.snap_y((o.y + 0.5).floor() + glyph.y),
			});
		}
	}
	e.scene.glyphs(e.glyphs, &paint);
}

// ---------------------------------------------------------------------------
// Hit testing

/// The deepest element of `node`'s subtree hit at scene point `p`.
fn hit_node(
	doc: &Document,
	node: NodeId,
	parent: Affine2,
	vp: [f32; 2],
	p: Vec2,
	sc: &mut Scratch,
) -> Option<NodeId> {
	let n = doc.node(node);
	let tag = n.tag()?;
	let style = &*n.style.computed;
	if !renders(tag) || convert::display_none(style) {
		return None;
	}
	let m = parent * local_transform(doc, node, style, vp);
	if tag == Tag::G {
		return n
			.children
			.iter()
			.rev()
			.find_map(|&c| hit_node(doc, c, m, vp, p, sc));
	}
	if convert::no_pointer(style) || convert::hidden(style) {
		return None;
	}
	if tag == Tag::Text {
		let b = content_extent(doc, node, m, vp, false, sc)?;
		return (p.cmpge(b[0]).all() && p.cmple(b[1]).all()).then_some(node);
	}
	let s = shape(n, tag, style, vp, &mut sc.path)?;
	outline(s, &mut sc.path);
	sc.path.transform(&m);
	sc.path.flatten(0.25, &mut sc.lines);
	let filled = tag != Tag::Line
		&& paints(style, Property::Fill)
		&& sc
			.lines
			.contains(p, fill_rule(n) == tiny_skia::FillRule::EvenOdd);
	let stroked = paints(style, Property::Stroke)
		&& sc.lines.distance(p) <= stroke_width(style, vp) * scale_of(&m) * 0.5;
	(filled || stroked).then_some(node)
}
