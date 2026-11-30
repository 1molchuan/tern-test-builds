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
//! - Fills and strokes retain their Bézier geometry in [`gfx::Scene`]; coverage
//!   is evaluated at the final device scale. Masks compose retained drawing
//!   operations in isolated GPU layers.
//! - [`crate::Document::hit_test`] finds SVG elements by their filled and
//!   stroked geometry, honoring `pointer-events` and `visibility`.
//!
//! Gaps: text strokes are not painted; `tspan`,
//! `use`, `pattern`, `radialGradient`, `clipPath` elements, markers and
//! nested `svg` elements are not supported; `url(#id)` references resolve
//! inside the same outer `svg` only.
//!
//! [`Tag`]: crate::Tag
//! [`Document::create`]: crate::Document::create
//! [`Document::set_attr`]: crate::Document::set_attr

mod attrs;

use std::sync::{Arc, LazyLock};

use stencil_color::Rgba;
use stencil_hash::HashMap;
use stencil_math::{Affine2, Mat4, Vec2, Vec4};

use self::attrs::Name;
use super::{convert, emit::Emitter, geometry};
use crate::{
	AttrValue, ComputedStyle, Document, Node, NodeId, Tag,
	css::{Keyword, Length, Property, Value},
	gfx::{
		self,
		svg_path::{self as path, Path, Polylines},
	},
	style, text as txt,
};

/// Curve flattening tolerance, device px.
const TOLERANCE_PX: f32 = 0.2;

/// What the painter keeps of a node between scene builds: what it parsed
/// from the node's attributes, each part beside the values it was parsed
/// from, so that a repaint finding those unchanged parses nothing. Dropped
/// with the node.
#[derive(Default)]
pub struct CachedPath {
	/// A shape's outline.
	shape:     Option<KeptShape>,
	/// An `svg` element's `viewBox` and `preserveAspectRatio` values and the
	/// [`View`] they parse to.
	view:      Option<([Option<AttrValue>; 2], View)>,
	/// The `transform` attribute's value and the matrix it parses to.
	transform: Option<(AttrValue, Affine2)>,
}

/// A shape's last user-space outline; placement changes keep its GPU caches.
struct KeptShape {
	/// The values of the shape's geometry attributes ([`geometry_attrs`]) the
	/// outline was built from.
	attrs:   [Option<AttrValue>; 4],
	/// What their lengths resolved against. With `attrs`, all the outline
	/// depends on: it stands while both do.
	metrics: Metrics,
	/// The outline's segments.
	outline: Path,
	/// The outline's exact bounds.
	bounds:  Option<[Vec2; 2]>,
	path:    gfx::Path,
}

/// What a shape's lengths resolve against ([`shape`]).
#[derive(Clone, Copy, PartialEq)]
struct Metrics {
	/// The font size (`em`).
	font_size: f32,
	/// The viewport size in user units (percentages).
	vp:        gfx::Size,
	/// A `rect`'s computed `rx` and `ry`.
	radii:     [Option<f32>; 2],
}

impl Metrics {
	fn of(tag: Tag, style: &ComputedStyle, vp: gfx::Size) -> Self {
		let radii = if tag == Tag::Rect {
			[style.px_opt(Property::Rx, vp.w), style.px_opt(Property::Ry, vp.h)]
		} else {
			[None; 2]
		};
		Self { font_size: style.font_size(), vp, radii }
	}
}

/// An `svg` element's `viewBox` with how `preserveAspectRatio` fits it into
/// the box; `None` without a valid `viewBox`.
type View = Option<(gfx::Rect, attrs::Aspect)>;

/// Parses `svg` element `n`'s [`View`].
fn parse_view(n: &Node) -> View {
	attrs::view_box(n).map(|view_box| (view_box, attrs::Aspect::of(n)))
}

/// [`parse_view`] of `svg` element `n` (node `node`), parsed again only when
/// the value of `viewBox` or `preserveAspectRatio` differs from the one kept.
fn kept_view(kept: &mut HashMap<NodeId, CachedPath>, node: NodeId, n: &Node) -> View {
	let values = [attrs::value(n, Name::ViewBox), attrs::value(n, Name::PreserveAspectRatio)];
	let entry = kept.entry(node).or_default();
	if let Some((last, view)) = &entry.view
		&& last.each_ref().map(Option::as_ref) == values
	{
		return *view;
	}
	let view = parse_view(n);
	entry.view = Some((values.map(|value| value.cloned()), view));
	view
}

/// The `transform` attribute of `n` (node `node`) as a matrix, parsed again
/// only when its value differs from the one kept; identity when absent.
fn kept_transform(kept: &mut HashMap<NodeId, CachedPath>, node: NodeId, n: &Node) -> Affine2 {
	let Some(value) = attrs::value(n, Name::Transform) else {
		return Affine2::IDENTITY;
	};
	let entry = kept.entry(node).or_default();
	if let Some((last, m)) = &entry.transform
		&& last == value
	{
		return *m;
	}
	let m = attrs::transform(n);
	entry.transform = Some((value.clone(), m));
	m
}

/// Unit-square clip shared by every mask region.
static MASK_RECT: LazyLock<gfx::Path> = LazyLock::new(|| {
	gfx::PathBuilder::from_rect(gfx::Rect::new(0.0, 0.0, 1.0, 1.0)).expect("unit rectangle")
});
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
	e:     &'c mut Emitter<'a>,
	/// The outer `svg` (scope of `url(#id)` references).
	root:  NodeId,
	/// Viewport size in user units (percentage basis).
	vp:    gfx::Size,
	/// Outline scratch.
	path:  Path,
	/// Path-length measurement scratch for normalized dashes.
	lines: Polylines,
	/// Extent query scratch.
	sc:    Scratch,
	/// Active masks, guarding circular references.
	masks: Vec<NodeId>,
}

/// The user space of `svg` element `n` with box geometry `g` and `view`
/// ([`parse_view`]): user → scene
/// transform and the viewport size in user units. `None` when a zero-size
/// `viewBox` disables rendering. Without a `viewBox` a user unit is a CSS px
/// at the `svg`'s zoom (its content is never zoomed itself).
///
/// The content starts at the pixel-snapped content box but keeps the size it
/// was laid out at: the snapped box's size moves by a px with where its
/// edges fall, and a `viewBox` stretched over it would scale the drawing up
/// and down as the box moves by fractions of a px (a formula shrinking and
/// growing as its transcript scrolls).
fn viewport(n: &Node, g: &geometry::BoxGeom, view: View) -> Option<(Affine2, gfx::Size)> {
	let snapped = g.content_box();
	let l = &n.layout;
	let (bt, br, bb, bl) = (l.border.top, l.border.right, l.border.bottom, l.border.left);
	let (pt, pr, pb, pl) = (l.padding.top, l.padding.right, l.padding.bottom, l.padding.left);
	let content = gfx::Rect::new(
		snapped.x,
		snapped.y,
		(l.width - bl - br - pl - pr).max(0.0),
		(l.height - bt - bb - pt - pb).max(0.0),
	);
	let base = Affine2::from_translation(content.origin());
	match view {
		Some((vb, aspect)) if vb.w > 0.0 && vb.h > 0.0 => {
			Some((base * aspect.map(vb, content.w, content.h), vb.size()))
		},
		Some(_) => None,
		None => {
			let zoom = n.style.computed.zoom();
			Some((base * Affine2::from_scale(Vec2::splat(zoom)), content.size() / zoom))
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
	let Some((m, vp)) = viewport(n, g, kept_view(e.svg_paths, node, n)) else {
		return;
	};
	let mut cx = Cx {
		e,
		root: node,
		vp,
		path: Path::default(),
		lines: Polylines::default(),
		sc: Scratch::default(),
		masks: Vec::new(),
	};
	for &c in &n.children {
		paint_node(&mut cx, c, m);
	}
}

/// Paint extent of `svg` element `node`'s content in its border-box space
/// (layer bounds of an enclosing stacking context).
pub(super) fn ink(doc: &Document, node: NodeId) -> Option<gfx::Rect> {
	let n = doc.node(node);
	if !has_content(doc, n) {
		return None;
	}
	let g = geometry::BoxGeom::of(doc, node, Vec2::ZERO, Vec2::ZERO);
	let (m, vp) = viewport(n, &g, parse_view(n))?;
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
	let g = geometry::BoxGeom::of(doc, root, Vec2::ZERO, Vec2::ZERO);
	let Some((mut m, vp)) = viewport(rn, &g, parse_view(rn)) else {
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
	let (m, vp) = viewport(n, g, parse_view(n))?;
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
fn local_transform(doc: &Document, node: NodeId, style: &ComputedStyle, vp: gfx::Size) -> Affine2 {
	local_transform_with(doc, node, style, vp, || attrs::transform(doc.node(node)))
}

/// [`local_transform`] with the `transform` attribute's matrix from
/// `attribute`, asked only when no CSS `transform` is set.
fn local_transform_with(
	doc: &Document,
	node: NodeId,
	style: &ComputedStyle,
	vp: gfx::Size,
	attribute: impl FnOnce() -> Affine2,
) -> Affine2 {
	let affine = |m: Mat4| {
		Affine2::from_cols_array(&[
			m.x_axis.x, m.x_axis.y, m.y_axis.x, m.y_axis.y, m.w_axis.x, m.w_axis.y,
		])
	};
	let authored = geometry::transform(style, vp.w, vp.h).map_or_else(attribute, affine);
	let set = super::look::Look::of_node(doc.node(node)).transforms;
	if set == 0 {
		return authored;
	}
	let origin = geometry::origin(style, Property::TransformOrigin, vp.w, vp.h);
	crate::extension::transform(doc, node, origin, set).map_or(authored, |m| affine(m) * authored)
}

/// Uniform scale factor of `m` (stroke widths, blur radii).
fn scale_of(m: &Affine2) -> f32 {
	m.matrix2.determinant().abs().sqrt()
}

/// Whether `m` keeps axis-aligned rectangles axis-aligned.
fn axis_aligned(m: &Affine2) -> bool {
	m.matrix2.x_axis.y.abs() < 1e-6 && m.matrix2.y_axis.x.abs() < 1e-6
}

/// `m` as a 3D matrix (layer transforms).
#[cfg_attr(
	wasm,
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
	gfx::Rect::from_corners(lo, hi)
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

/// Paints one node with parent user space `parent` → scene.
fn paint_node(cx: &mut Cx<'_, '_>, node: NodeId, parent: Affine2) {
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
	let vp = cx.vp;
	let kept = &mut *cx.e.svg_paths;
	let m = parent * local_transform_with(doc, node, style, vp, || kept_transform(kept, node, n));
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
	let space = super::look::Look::of_node(n).local_space
		|| convert::has_filters(style, Property::BackdropFilter)
		|| (!axis_aligned(&m) && (tag == Tag::Text || clipped));
	let inner = if space { Affine2::IDENTITY } else { m };
	let shape = tag != Tag::G;
	let count = u8::from(paints(style, Property::Fill))
		+ u8::from(tag != Tag::Text && paints(style, Property::Stroke));
	let own = resolve_mask(doc, cx.root, node, inner, cx.vp, &mut cx.sc);
	let fold = own.is_none() && !filtered && (opacity >= 1.0 || (shape && count <= 1));
	let layer = space || !fold;
	let mut layer_bounds = gfx::Rect::default();
	if layer {
		let Some(bounds) = source_extent(doc, node, inner, cx.vp, true, &mut cx.sc) else {
			return;
		};
		layer_bounds = to_rect(bounds).outset(1.0);
		let mut l = gfx::Layer::new(layer_bounds);
		if space {
			l.transform = mat4(&m);
		}
		l.opacity = opacity;
		super::filters::filters(
			cx.e,
			node,
			style,
			Property::Filter,
			cx.vp.w,
			cx.vp.h,
			l.bounds,
			&mut l.filters,
		);
		l.shape = super::filters::layer_shape(cx.e.doc, node, style, cx.vp.w, cx.vp.h);
		if !convert::hidden(style) {
			let border = gfx::Rect::from_origin_size(Vec2::ZERO, cx.vp);
			super::filters::filters(
				cx.e,
				node,
				style,
				Property::BackdropFilter,
				cx.vp.w,
				cx.vp.h,
				border,
				&mut l.backdrop,
			);
			if !l.backdrop.is_empty() {
				l.backdrop_shape = Some((border, convert::radii(style, cx.vp.w, cx.vp.h)));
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
	let clip = clipped
		.then(|| {
			let bbox = content_extent(doc, node, Affine2::IDENTITY, cx.vp, false, &mut cx.sc)?;
			let [lo, hi] = bbox;
			let (r, _) =
				geometry::clip_path(style, gfx::Rect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y))?;
			let b = map_bounds(&inner, [r.origin(), r.max()]);
			Some(to_rect(b))
		})
		.flatten();
	if let Some(r) = clip {
		cx.e.scene.push_clip(r, gfx::Radii::ZERO);
	}
	let alpha = if layer { 1.0 } else { opacity };
	match tag {
		Tag::G => {
			for &c in &n.children {
				paint_node(cx, c, inner);
			}
		},
		Tag::Text => paint_text(cx, node, inner, alpha),
		_ => paint_shape(cx, node, tag, inner, alpha),
	}
	if clip.is_some() {
		cx.e.scene.pop_clip();
	}
	if let Some(mask) = own {
		paint_mask(cx, &mask, layer_bounds);
	}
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
	vp: gfx::Size,
	path: &mut Path,
) -> Option<Shape> {
	let fs = style.font_size();
	let gfx::Size { w, h } = vp;
	let diag = Vec2::from(vp).length() / std::f32::consts::SQRT_2;
	let len = |name: Name, basis: f32| attrs::length(n, name, basis, fs).unwrap_or(0.0);
	path.clear();
	match tag {
		Tag::Circle => {
			let r = len(Name::R, diag);
			(r > 0.0).then(|| Shape::Circle { c: Vec2::new(len(Name::Cx, w), len(Name::Cy, h)), r })
		},
		Tag::Rect => {
			let s = Vec2::new(len(Name::Width, w), len(Name::Height, h));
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
			let rr = Vec2::new(rx, ry).min(s * 0.5);
			Some(Shape::Rect { p: Vec2::new(len(Name::X, w), len(Name::Y, h)), s, rr })
		},
		Tag::Line => {
			path
				.segs
				.push(path::Seg::Move(Vec2::new(len(Name::X1, w), len(Name::Y1, h))));
			path
				.segs
				.push(path::Seg::Line(Vec2::new(len(Name::X2, w), len(Name::Y2, h))));
			Some(Shape::Outline)
		},
		Tag::Path => {
			path.parse(&attrs::text(n, Name::D)?);
			(!path.segs.is_empty()).then_some(Shape::Outline)
		},
		_ => None,
	}
}

/// The geometry attributes of shape `tag`: every attribute [`shape`] reads
/// of the element.
const fn geometry_attrs(tag: Tag) -> &'static [Name] {
	match tag {
		Tag::Circle => &[Name::R, Name::Cx, Name::Cy],
		Tag::Rect => &[Name::Width, Name::Height, Name::X, Name::Y],
		Tag::Line => &[Name::X1, Name::Y1, Name::X2, Name::Y2],
		Tag::Path => &[Name::D],
		_ => &[],
	}
}

/// The retained outline of shape `n` (node `node`) and its user-space
/// bounds: the kept one while the attribute values and metrics it was built
/// from stand, else built again in `scratch`, keeping the retained path (and
/// its GPU caches) when the segments come out the same. `None` for
/// non-shapes and degenerate shapes.
fn kept_outline(
	kept: &mut HashMap<NodeId, CachedPath>,
	scratch: &mut Path,
	node: NodeId,
	n: &Node,
	tag: Tag,
	style: &ComputedStyle,
	vp: gfx::Size,
) -> Option<(gfx::Path, Option<[Vec2; 2]>)> {
	let names = geometry_attrs(tag);
	let values: [Option<&AttrValue>; 4] =
		std::array::from_fn(|i| names.get(i).and_then(|&name| attrs::value(n, name)));
	let metrics = Metrics::of(tag, style, vp);
	if let Some(CachedPath { shape: Some(shape), .. }) = kept.get(&node)
		&& shape.metrics == metrics
		&& shape.attrs.each_ref().map(Option::as_ref) == values
	{
		return Some((shape.path.clone(), shape.bounds));
	}
	let built = shape(n, tag, style, vp, scratch)?;
	outline(built, scratch);
	let attrs = values.map(|value| value.cloned());
	let entry = kept.entry(node).or_default();
	if let Some(shape) = &mut entry.shape
		&& shape.outline.segs == scratch.segs
	{
		shape.attrs = attrs;
		shape.metrics = metrics;
		return Some((shape.path.clone(), shape.bounds));
	}
	let path = retained_path(scratch)?;
	let bounds = scratch.bounds();
	if let Some(shape) = &mut entry.shape {
		shape.attrs = attrs;
		shape.metrics = metrics;
		shape.outline.segs.clone_from(&scratch.segs);
		shape.bounds = bounds;
		shape.path = path.clone();
	} else {
		let outline = scratch.clone();
		entry.shape = Some(KeptShape { attrs, metrics, outline, bounds, path: path.clone() });
	}
	Some((path, bounds))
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
fn stroke_width(style: &ComputedStyle, vp: gfx::Size) -> f32 {
	let diag = Vec2::from(vp).length() / std::f32::consts::SQRT_2;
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
	vp: gfx::Size,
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
	vp: gfx::Size,
	ink: bool,
	sc: &mut Scratch,
) -> Option<[Vec2; 2]> {
	let source = source_extent(doc, node, m, vp, ink, sc)?;
	if !ink {
		return Some(source);
	}
	let local = map_bounds(&m.inverse(), source);
	let filtered =
		super::filters::filter_bounds(&doc.node(node).style.computed, vp.w, vp.h, to_rect(local));
	Some(map_bounds(&m, [filtered.origin(), filtered.max()]))
}

/// Content before this node's filters; descendant filter output is included.
fn source_extent(
	doc: &Document,
	node: NodeId,
	m: Affine2,
	vp: gfx::Size,
	ink: bool,
	sc: &mut Scratch,
) -> Option<[Vec2; 2]> {
	let n = doc.node(node);
	let tag = n.tag()?;
	let style = &*n.style.computed;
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
				[r.origin(), r.max()]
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
			let stroke = if ink && paints(style, Property::Stroke) {
				let join = match style.keyword(Property::StrokeLinejoin) {
					Some(Keyword::Round | Keyword::Bevel) => 1.0,
					_ => style
						.number(Property::StrokeMiterlimit)
						.unwrap_or(4.0)
						.max(1.0),
				};
				let cap = if style.is(Property::StrokeLinecap, Keyword::Square) {
					std::f32::consts::SQRT_2
				} else {
					1.0
				};
				let pad = Vec2::splat(stroke_width(style, vp) * 0.5 * join.max(cap));
				// Expand in user space before the affine map: determinant-based
				// widths clip nonuniform strokes and acute miter joins.
				sc.path
					.hull()
					.map(|[lo, hi]| map_bounds(&m, [lo - pad, hi + pad]))
			} else {
				None
			};
			sc.path.transform(&m);
			let bounds = if ink {
				sc.path.hull()
			} else {
				sc.path.bounds()
			};
			union(bounds, stroke)
		},
	}?;
	if ink && let Some(shape) = super::filters::source_bounds(n, vp.w, vp.h) {
		let shape = map_bounds(&m, [shape.origin(), shape.max()]);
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
	vp: gfx::Size,
) -> (Vec2, f32, f32) {
	let fs = style.font_size();
	let origin = Vec2::new(
		first_length(n, Name::X, vp.w, fs).unwrap_or(0.0),
		first_length(n, Name::Y, vp.h, fs).unwrap_or(0.0),
	);
	let chars = text_of(doc, n).chars().count();
	#[expect(clippy::cast_precision_loss, reason = "text lengths are small")]
	let width = chars as f32 * fs;
	(origin, fs, width)
}

/// The first length of a list attribute (`x="10 20"` → 10).
fn first_length(n: &Node, name: Name, basis: f32, fs: f32) -> Option<f32> {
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
	let mut stack: smallvec::SmallVec<[NodeId; 32]> = smallvec::smallvec![root];
	while let Some(at) = stack.pop() {
		let n = doc.node(at);
		if n
			.attr(crate::Atom::ID)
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
	vp: gfx::Size,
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
	vp: gfx::Size,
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
		let offset = attrs::fraction(s, Name::Offset)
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
	let user = attrs::text(g, Name::GradientUnits).is_some_and(|u| u == "userSpaceOnUse");
	let gt = attrs::transform_named(g, Name::GradientTransform);
	let (space, p1, p2) = if user {
		let fs = g.style.computed.font_size();
		let l = |name: Name, basis: f32, default: f32| {
			attrs::length(g, name, basis, fs).unwrap_or(default)
		};
		let p1 = Vec2::new(l(Name::X1, vp.w, 0.0), l(Name::Y1, vp.h, 0.0));
		let p2 = Vec2::new(l(Name::X2, vp.w, vp.w), l(Name::Y2, vp.h, 0.0));
		(*m * gt, p1, p2)
	} else {
		let [lo, hi] = bbox?;
		let size = hi - lo;
		if size.x <= 0.0 || size.y <= 0.0 {
			return None;
		}
		let bb = Affine2::from_cols_array(&[size.x, 0.0, 0.0, size.y, lo.x, lo.y]);
		let f = |name: Name, default: f32| attrs::fraction(g, name).unwrap_or(default);
		let p1 = Vec2::new(f(Name::X1, 0.0), f(Name::Y1, 0.0));
		let p2 = Vec2::new(f(Name::X2, 1.0), f(Name::Y2, 0.0));
		(*m * bb * gt, p1, p2)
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
		start: Vec2::from(start.to_array()),
		end: Vec2::from(end.to_array()),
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
		.array_windows()
		.all(|[a, b]| (a.color.a() - b.color.a()).abs() < 0.01)
	{
		return stops;
	}
	let mut out = Vec::with_capacity(stops.len() * usize::from(STEPS));
	for &[a, b] in stops.array_windows() {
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

// ---------------------------------------------------------------------------
// Masks

/// Resolves `target`'s `mask="url(#id)"` for its user space `m`.
fn resolve_mask(
	doc: &Document,
	root: NodeId,
	target: NodeId,
	m: Affine2,
	vp: gfx::Size,
	sc: &mut Scratch,
) -> Option<MaskRef> {
	let text = attrs::text(doc.node(target), Name::Mask)?;
	let id = attrs::url_id(&text)?;
	let node = find_id(doc, root, id)?;
	let mk = doc.node(node);
	if mk.tag() != Some(Tag::Mask) {
		return None;
	}
	let user_region = attrs::text(mk, Name::MaskUnits).is_some_and(|u| u == "userSpaceOnUse");
	let bbox_content =
		attrs::text(mk, Name::MaskContentUnits).is_some_and(|u| u == "objectBoundingBox");
	let mut bbox = || -> Option<Affine2> {
		let [lo, hi] = content_extent(doc, target, Affine2::IDENTITY, vp, false, sc)?;
		let s = hi - lo;
		(s.x > 0.0 && s.y > 0.0).then(|| Affine2::from_cols_array(&[s.x, 0.0, 0.0, s.y, lo.x, lo.y]))
	};
	let fs = mk.style.computed.font_size();
	let region = if user_region {
		let l = |name: Name, basis: f32, default: f32| {
			attrs::length(mk, name, basis, fs).unwrap_or(default)
		};
		let (x, y) = (l(Name::X, vp.w, -0.1 * vp.w), l(Name::Y, vp.h, -0.1 * vp.h));
		let (w, h) = (l(Name::Width, vp.w, 1.2 * vp.w), l(Name::Height, vp.h, 1.2 * vp.h));
		m * Affine2::from_cols_array(&[w, 0.0, 0.0, h, x, y])
	} else {
		let f = |name: Name, default: f32| attrs::fraction(mk, name).unwrap_or(default);
		m * bbox()?
			* Affine2::from_cols_array(&[
				f(Name::Width, 1.2),
				0.0,
				0.0,
				f(Name::Height, 1.2),
				f(Name::X, -0.1),
				f(Name::Y, -0.1),
			])
	};
	let content = if bbox_content { m * bbox()? } else { m };
	let bounds = to_rect(map_bounds(&region, [Vec2::ZERO, Vec2::ONE]));
	Some(MaskRef { node, content, region, bounds })
}

/// Composites a mask's retained content over the whole isolated group.
/// The full group bounds are essential: transparent mask pixels erase too.
fn paint_mask(cx: &mut Cx<'_, '_>, mask: &MaskRef, bounds: gfx::Rect) {
	let mut layer = gfx::Layer::new(bounds);
	layer.blend = gfx::BlendMode::DestinationIn;
	layer.filters.push(gfx::Filter::LuminanceToAlpha);
	cx.e.scene.push_layer(layer);
	if mask.bounds.intersects(&bounds) && !cx.masks.contains(&mask.node) {
		cx.masks.push(mask.node);
		cx.e
			.scene
			.push_path_clip(&MASK_RECT, gfx::FillRule::NonZero, mask.region);
		for &child in &cx.e.doc.node(mask.node).children {
			paint_node(cx, child, mask.content);
		}
		cx.e.scene.pop_clip();
		cx.masks.pop();
	}
	cx.e.scene.pop_layer();
}

/// `fill-rule` from the attribute (`evenodd` / default `nonzero`).
fn fill_rule(n: &Node) -> gfx::FillRule {
	if attrs::text(n, Name::FillRule).is_some_and(|r| r == "evenodd") {
		gfx::FillRule::EvenOdd
	} else {
		gfx::FillRule::NonZero
	}
}

/// The retained Bézier outline of `p` in its existing coordinate space.
fn retained_path(p: &Path) -> Option<gfx::Path> {
	let mut b = gfx::PathBuilder::new();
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

/// The stroke style of `n` with scale `k` (user → device) and the
/// device-space outline length `len` (for `pathLength`).
fn stroke_style(
	n: &Node,
	style: &ComputedStyle,
	vp: gfx::Size,
	k: f32,
	len: f32,
) -> gfx::StrokeStyle {
	gfx::StrokeStyle {
		width:       stroke_width(style, vp) * k,
		cap:         match style.keyword(Property::StrokeLinecap) {
			Some(Keyword::Round) => gfx::LineCap::Round,
			Some(Keyword::Square) => gfx::LineCap::Square,
			_ => gfx::LineCap::Butt,
		},
		join:        match style.keyword(Property::StrokeLinejoin) {
			Some(Keyword::Round) => gfx::LineJoin::Round,
			Some(Keyword::Bevel) => gfx::LineJoin::Bevel,
			_ => gfx::LineJoin::Miter,
		},
		miter_limit: style.number(Property::StrokeMiterlimit).unwrap_or(4.0),
		dash:        dashes(n, style, vp, len, k),
	}
}

/// The dash pattern and offset of `n` in output units: `len` is the outline
/// length in output units and `k` the user → output scale (`pathLength`
/// rescales user units to the outline). `None` for solid strokes.
fn dashes(
	n: &Node,
	style: &ComputedStyle,
	vp: gfx::Size,
	len: f32,
	k: f32,
) -> Option<(Arc<[f32]>, f32)> {
	let Value::Dashes(list) = style.get(Property::StrokeDasharray) else {
		return None;
	};
	let diag = Vec2::from(vp).length() / std::f32::consts::SQRT_2;
	let cx = style.length_context(diag);
	let unit = match attrs::number(n, Name::PathLength) {
		Some(pl) if pl > 0.0 => len / pl,
		_ => k,
	};
	// An odd list repeats once to an even one; collected in one allocation.
	let count = list.len() << (list.len() % 2);
	let pattern: Arc<[f32]> = (0..count)
		.map(|i| {
			let l: &Length = &list[i % list.len()];
			l.resolve(&cx) * unit
		})
		.collect();
	if pattern.iter().any(|v| *v < 0.0 || !v.is_finite()) || pattern.iter().sum::<f32>() <= 0.0 {
		return None;
	}
	let offset = style
		.px_opt(Property::StrokeDashoffset, diag)
		.unwrap_or(0.0)
		* unit;
	Some((pattern, offset))
}

// ---------------------------------------------------------------------------
// Shapes

/// Retains a shape's fill and stroke in user space under transform `m`.
fn paint_shape(cx: &mut Cx<'_, '_>, node: NodeId, tag: Tag, m: Affine2, alpha: f32) {
	let doc = cx.e.doc;
	let n = doc.node(node);
	let style = &*n.style.computed;
	if convert::hidden(style) {
		return;
	}
	let kept = kept_outline(cx.e.svg_paths, &mut cx.path, node, n, tag, style, cx.vp);
	let Some((path, bbox)) = kept else {
		return;
	};
	let paint = |property, opacity| {
		paint_of(doc, cx.root, style, property, opacity, alpha, bbox, &Affine2::IDENTITY, cx.vp)
	};
	if tag != Tag::Line
		&& let Some(fill) = paint(Property::Fill, Property::FillOpacity)
	{
		cx.e.scene.fill_path(&path, fill_rule(n), m, &fill);
	}
	if stroke_width(style, cx.vp) > 0.0
		&& let Some(stroke) = paint(Property::Stroke, Property::StrokeOpacity)
	{
		let length = if matches!(style.get(Property::StrokeDasharray), Value::Dashes(_))
			&& attrs::number(n, Name::PathLength).is_some_and(|length| length > 0.0)
			&& let Some(CachedPath { shape: Some(kept), .. }) = cx.e.svg_paths.get(&node)
		{
			let scale = m.matrix2.x_axis.length().max(m.matrix2.y_axis.length()) * cx.e.scale;
			kept
				.outline
				.flatten(TOLERANCE_PX / scale.max(1e-6), &mut cx.lines);
			cx.lines.length()
		} else {
			0.0
		};
		let style = stroke_style(n, style, cx.vp, 1.0, length);
		cx.e.scene.stroke_path(&path, &style, m, &stroke);
	}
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
	let x = first_length(n, Name::X, cx.vp.w, fs).unwrap_or(0.0);
	let y = first_length(n, Name::Y, cx.vp.h, fs).unwrap_or(0.0);
	let anchor = doc
		.inclusive_ancestors(node)
		.take_while(|&a| a != cx.root)
		.find_map(|a| attrs::text(doc.node(a), Name::TextAnchor).map(|t| t.into_owned()));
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
	vp: gfx::Size,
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
		&& sc.lines.contains(p, fill_rule(n) == gfx::FillRule::EvenOdd);
	let stroked = paints(style, Property::Stroke)
		&& sc.lines.distance(p) <= stroke_width(style, vp) * scale_of(&m) * 0.5;
	(filled || stroked).then_some(node)
}

#[cfg(test)]
mod tests {
	use super::*;

	/// A document with an `svg` holding one `tag` element with `attrs`:
	/// the document, the `svg` and the element.
	fn document(tag: Tag, attrs: &[(&'static str, &'static str)]) -> (Document, NodeId, NodeId) {
		let mut doc = Document::new();
		doc.set_viewport(200.0, 200.0, 1.0);
		let svg = doc.create(Tag::Svg);
		let body = doc.body();
		doc.append(body, svg);
		let node = doc.create(tag);
		for &(name, value) in attrs {
			doc.set_attr(node, name, value);
		}
		doc.append(svg, node);
		doc.update(0.0);
		(doc, svg, node)
	}

	/// The outline kept for shape `node` after a paint at viewport `vp`.
	fn outlined(
		kept: &mut HashMap<NodeId, CachedPath>,
		scratch: &mut Path,
		doc: &Document,
		node: NodeId,
		vp: gfx::Size,
	) -> Vec<path::Seg> {
		let n = doc.node(node);
		let tag = n.tag().expect("an element");
		kept_outline(kept, scratch, node, n, tag, &n.style.computed, vp).expect("a shape");
		let shape = kept[&node].shape.as_ref().expect("a kept shape");
		shape.outline.segs.clone()
	}

	/// The outline of shape `node` built with nothing kept.
	fn fresh(doc: &Document, node: NodeId, vp: gfx::Size) -> Vec<path::Seg> {
		outlined(&mut HashMap::default(), &mut Path::default(), doc, node, vp)
	}

	#[test]
	fn a_changed_geometry_attribute_rebuilds_the_outline() {
		let cases: [(Tag, &[(&str, &str)], &[(&str, &str)]); 4] = [
			(Tag::Circle, &[("r", "5"), ("cx", "10"), ("cy", "10")], &[
				("r", "6"),
				("cx", "50%"),
				("cy", "2em"),
			]),
			(Tag::Rect, &[("width", "8"), ("height", "6"), ("x", "1"), ("y", "2")], &[
				("width", "9"),
				("height", "7"),
				("x", "3"),
				("y", "4"),
			]),
			(Tag::Line, &[("x1", "0"), ("y1", "0"), ("x2", "8"), ("y2", "8")], &[
				("x1", "1"),
				("y1", "2"),
				("x2", "9"),
				("y2", "10"),
			]),
			(Tag::Path, &[("d", "M0 0h8v8z")], &[("d", "M0 0h9v9z")]),
		];
		let vp = gfx::Size::new(100.0, 100.0);
		for (tag, attrs, changes) in cases {
			let (mut doc, _, node) = document(tag, attrs);
			let mut kept = HashMap::default();
			let mut scratch = Path::default();
			let mut before = outlined(&mut kept, &mut scratch, &doc, node, vp);
			for &(name, value) in changes {
				doc.set_attr(node, name, value);
				let now = outlined(&mut kept, &mut scratch, &doc, node, vp);
				assert_eq!(now, fresh(&doc, node, vp), "{tag:?} {name}");
				assert_ne!(now, before, "{tag:?} {name} kept the outline before");
				before = now;
			}
			// A repaint with nothing changed leaves the scratch alone: it
			// parses and builds nothing.
			scratch.segs.clear();
			assert_eq!(outlined(&mut kept, &mut scratch, &doc, node, vp), before);
			assert!(scratch.segs.is_empty(), "{tag:?} was built again");
		}
	}

	#[test]
	fn an_outline_follows_the_viewport_and_the_computed_radii() {
		let (mut doc, _, node) = document(Tag::Rect, &[("width", "50%"), ("height", "10")]);
		let mut kept = HashMap::default();
		let mut scratch = Path::default();
		let narrow = outlined(&mut kept, &mut scratch, &doc, node, gfx::Size::new(100.0, 100.0));
		let wide = outlined(&mut kept, &mut scratch, &doc, node, gfx::Size::new(200.0, 100.0));
		assert_ne!(wide, narrow);
		assert_eq!(wide, fresh(&doc, node, gfx::Size::new(200.0, 100.0)));
		doc.set_style(node, "rx: 3px");
		doc.update(1.0);
		let round = outlined(&mut kept, &mut scratch, &doc, node, gfx::Size::new(200.0, 100.0));
		assert_ne!(round, wide);
		assert_eq!(round, fresh(&doc, node, gfx::Size::new(200.0, 100.0)));
	}

	#[test]
	fn a_changed_view_or_transform_attribute_parses_again() {
		let (mut doc, svg, node) = document(Tag::G, &[("transform", "translate(4 2)")]);
		let mut kept = HashMap::default();
		let view = |kept: &mut HashMap<NodeId, CachedPath>, doc: &Document| {
			kept_view(kept, svg, doc.node(svg))
		};
		let meet = attrs::Aspect { align: Some(Vec2::new(0.5, 0.5)), slice: false };
		assert_eq!(view(&mut kept, &doc), None);
		doc.set_attr(svg, "viewBox", "0 0 16 8");
		assert_eq!(view(&mut kept, &doc), Some((gfx::Rect::new(0.0, 0.0, 16.0, 8.0), meet)));
		assert_eq!(view(&mut kept, &doc), Some((gfx::Rect::new(0.0, 0.0, 16.0, 8.0), meet)));
		doc.set_attr(svg, "viewBox", "0 0 32 8");
		assert_eq!(view(&mut kept, &doc), Some((gfx::Rect::new(0.0, 0.0, 32.0, 8.0), meet)));
		doc.set_attr(svg, "preserveAspectRatio", "none");
		let stretch = attrs::Aspect { align: None, slice: false };
		assert_eq!(view(&mut kept, &doc), Some((gfx::Rect::new(0.0, 0.0, 32.0, 8.0), stretch)));
		doc.remove_attr(svg, "viewBox");
		assert_eq!(view(&mut kept, &doc), None);

		let origin = |kept: &mut HashMap<NodeId, CachedPath>, doc: &Document| {
			kept_transform(kept, node, doc.node(node)).transform_point2(Vec2::ZERO)
		};
		assert_eq!(origin(&mut kept, &doc), Vec2::new(4.0, 2.0));
		assert_eq!(origin(&mut kept, &doc), Vec2::new(4.0, 2.0));
		doc.set_attr(node, "transform", "translate(1 3)");
		assert_eq!(origin(&mut kept, &doc), Vec2::new(1.0, 3.0));
		doc.remove_attr(node, "transform");
		assert_eq!(origin(&mut kept, &doc), Vec2::ZERO);
	}
}
