//! Display list: the drawing vocabulary the page's CSS needs, recorded in
//! logical (CSS) px and replayed by [`Renderer`](crate::Renderer).

use std::{
	ops::Range,
	sync::{
		Arc, Weak,
		atomic::{AtomicU64, Ordering},
	},
};

use parking_lot::Mutex;
use stencil_color::Rgba;

use crate::limits::MAX_SHAPES;

/// Axis-aligned rectangle in logical px.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Rect {
	/// Left edge.
	pub x: f32,
	/// Top edge.
	pub y: f32,
	/// Width.
	pub w: f32,
	/// Height.
	pub h: f32,
}

impl Rect {
	/// Rectangle from origin and size.
	pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
		Self { x, y, w, h }
	}

	/// Right edge.
	pub fn right(&self) -> f32 {
		self.x + self.w
	}

	/// Bottom edge.
	pub fn bottom(&self) -> f32 {
		self.y + self.h
	}

	/// True when the rectangle covers no area.
	pub fn is_empty(&self) -> bool {
		self.w <= 0.0 || self.h <= 0.0
	}

	/// Overlap of two rectangles (empty with zero size when disjoint).
	pub fn intersect(&self, o: &Self) -> Self {
		let x = self.x.max(o.x);
		let y = self.y.max(o.y);
		let r = self.right().min(o.right());
		let b = self.bottom().min(o.bottom());
		Self { x, y, w: (r - x).max(0.0), h: (b - y).max(0.0) }
	}

	/// Smallest rectangle containing both.
	pub fn union(&self, o: &Self) -> Self {
		let x = self.x.min(o.x);
		let y = self.y.min(o.y);
		Self { x, y, w: self.right().max(o.right()) - x, h: self.bottom().max(o.bottom()) - y }
	}

	/// Rectangle grown by `d` on every side (shrunk when negative).
	pub fn outset(&self, d: f32) -> Self {
		Self { x: self.x - d, y: self.y - d, w: self.w + 2.0 * d, h: self.h + 2.0 * d }
	}

	/// Rectangle moved by `(dx, dy)`.
	pub fn translate(&self, dx: f32, dy: f32) -> Self {
		Self { x: self.x + dx, y: self.y + dy, ..*self }
	}

	/// True when the rectangles overlap with positive area.
	pub fn intersects(&self, o: &Self) -> bool {
		self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
	}
}

/// Per-corner elliptical radii `[rx, ry]`, CSS `border-radius` order.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Radii {
	/// Top-left corner.
	pub tl: [f32; 2],
	/// Top-right corner.
	pub tr: [f32; 2],
	/// Bottom-right corner.
	pub br: [f32; 2],
	/// Bottom-left corner.
	pub bl: [f32; 2],
}

impl Radii {
	/// Square corners.
	pub const ZERO: Self = Self { tl: [0.0; 2], tr: [0.0; 2], br: [0.0; 2], bl: [0.0; 2] };

	/// The same circular radius on every corner.
	pub const fn all(r: f32) -> Self {
		Self { tl: [r, r], tr: [r, r], br: [r, r], bl: [r, r] }
	}

	/// True when every corner is square.
	pub fn is_zero(&self) -> bool {
		[self.tl, self.tr, self.br, self.bl]
			.iter()
			.all(|c| c[0] <= 0.0 || c[1] <= 0.0)
	}

	/// Radii scaled down per CSS Backgrounds 3 §5.5 so adjacent corners never
	/// overlap on `rect`; negative components become zero.
	pub fn clamped(&self, rect: &Rect) -> Self {
		let c = |v: [f32; 2]| [v[0].max(0.0), v[1].max(0.0)];
		let (tl, tr, br, bl) = (c(self.tl), c(self.tr), c(self.br), c(self.bl));
		let w = rect.w.max(0.0);
		let h = rect.h.max(0.0);
		let mut f = 1.0_f32;
		for (sum, len) in
			[(tl[0] + tr[0], w), (bl[0] + br[0], w), (tl[1] + bl[1], h), (tr[1] + br[1], h)]
		{
			if sum > len && sum > 0.0 {
				f = f.min(len / sum);
			}
		}
		let s = |v: [f32; 2]| [v[0] * f, v[1] * f];
		Self { tl: s(tl), tr: s(tr), br: s(br), bl: s(bl) }
	}

	/// Radii of the shape inset by per-side widths `[t, r, b, l]` (inner
	/// border edge), clamped at zero.
	pub fn inset(&self, widths: [f32; 4]) -> Self {
		let [t, r, b, l] = widths;
		Self {
			tl: [(self.tl[0] - l).max(0.0), (self.tl[1] - t).max(0.0)],
			tr: [(self.tr[0] - r).max(0.0), (self.tr[1] - t).max(0.0)],
			br: [(self.br[0] - r).max(0.0), (self.br[1] - b).max(0.0)],
			bl: [(self.bl[0] - l).max(0.0), (self.bl[1] - b).max(0.0)],
		}
	}

	/// Radii of a shadow shape spread by `s` px (CSS Backgrounds 3 §7.1.1):
	/// growing keeps sharp corners sharp, shrinking subtracts.
	pub fn spread(&self, s: f32) -> Self {
		let adj = |r: f32| {
			if s >= 0.0 {
				if r >= s || s == 0.0 {
					r + s
				} else {
					let q = r / s - 1.0;
					(r + s * (1.0 + q * q * q)).max(0.0)
				}
			} else {
				(r + s).max(0.0)
			}
		};
		let c = |v: [f32; 2]| [adj(v[0]), adj(v[1])];
		Self { tl: c(self.tl), tr: c(self.tr), br: c(self.br), bl: c(self.bl) }
	}
}

/// A gradient color stop at `offset` (0..1 along the gradient line/ray).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Stop {
	/// Position along the gradient, usually `0..=1`.
	pub offset: f32,
	/// Stop color (straight alpha; interpolation happens premultiplied).
	pub color:  Rgba,
}

/// Background tiling for gradient and procedural paints (`background-size`,
/// `background-position`, per-axis repetition and `space` gaps).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Tile {
	/// Tile grid origin, relative to the primitive (see [`Paint`]).
	pub origin:  [f32; 2],
	/// Tile size in logical px.
	pub size:    [f32; 2],
	/// Whether each axis repeats; false clips paint outside its one tile.
	pub repeat:  [bool; 2],
	/// Transparent gap after each repeated tile, in logical px.
	pub spacing: [f32; 2],
}

/// `linear-gradient()` / `repeating-linear-gradient()`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinearGradient {
	/// Gradient line start (offset 0).
	pub start:     [f32; 2],
	/// Gradient line end (offset 1).
	pub end:       [f32; 2],
	/// Color stops in ascending offset order.
	pub stops:     Vec<Stop>,
	/// Repeat the stop range along the line.
	pub repeating: bool,
	/// Optional tiling; geometry is then relative to each tile's top-left.
	pub tile:      Option<Tile>,
}

/// `radial-gradient()` / `repeating-radial-gradient()` with an explicit
/// ellipse.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
	/// Ellipse center.
	pub center:    [f32; 2],
	/// Ellipse radii `[rx, ry]` (offset 1 lies on this ellipse).
	pub radius:    [f32; 2],
	/// Color stops in ascending offset order.
	pub stops:     Vec<Stop>,
	/// Repeat the stop range outward as concentric rings.
	pub repeating: bool,
	/// Optional tiling; geometry is then relative to each tile's top-left.
	pub tile:      Option<Tile>,
}

/// An analytic rounded rectangle with gradient-normalized implicit distance.
///
/// Exponent 2 uses elliptical corners; larger exponents produce squircle
/// corners. Rendering clamps to 2..=8;
/// nonfinite exponents use 2.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Shape {
	/// Geometry in the current coordinate space.
	pub rect:     Rect,
	/// Per-corner elliptical radii.
	pub radii:    Radii,
	/// Corner superellipse exponent, clamped to 2..=8.
	pub exponent: f32,
}

/// Retained analytic geometry, smoothly unioned in recording order.
///
/// A smooth union evaluates every shape at every pixel, so a set draws,
/// clips and bounds with its first 64 valid shapes only; later ones are
/// ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct ShapeSet {
	/// Retained shapes; empty and nonfinite rectangles, and every shape
	/// after the first 64 valid ones, are ignored.
	pub shapes:     Arc<[Shape]>,
	/// Smooth-min blend width in local px; zero is an ordinary union.
	pub smoothness: f32,
}

impl ShapeSet {
	/// Retains shapes without copying their shared storage.
	pub fn new(shapes: impl Into<Arc<[Shape]>>, smoothness: f32) -> Self {
		Self { shapes: shapes.into(), smoothness }
	}

	/// The shapes that draw: the first [`MAX_SHAPES`] valid ones.
	pub(crate) fn drawn(&self) -> impl Iterator<Item = &Shape> {
		self
			.shapes
			.iter()
			.filter(|s| s.valid())
			.take(MAX_SHAPES as usize)
	}

	/// Conservative local bounds, including every smooth-min bulge.
	pub fn bounds(&self) -> Rect {
		let mut bounds: Option<Rect> = None;
		let mut count = 0;
		for shape in self.drawn() {
			bounds = Some(bounds.map_or(shape.rect, |b| b.union(&shape.rect)));
			count += 1;
		}
		let smoothness = if self.smoothness.is_finite() {
			self.smoothness.max(0.0)
		} else {
			0.0
		};
		bounds.map_or_else(Rect::default, |b| b.outset(smoothness * 0.25 * (count - 1) as f32))
	}
}

impl Shape {
	pub(crate) fn valid(&self) -> bool {
		!self.rect.is_empty()
			&& [self.rect.x, self.rect.y, self.rect.w, self.rect.h]
				.iter()
				.all(|v| v.is_finite())
	}
}

/// A moving radial anchor, in paint-local px. Angular frequencies use seconds.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ColorAnchor {
	/// Resting center relative to the primitive origin.
	pub position:  [f32; 2],
	/// Smooth falloff reach in local px.
	pub radius:    f32,
	/// Straight-alpha anchor color.
	pub color:     Rgba,
	/// Per-axis orbit amplitude in local px.
	pub amplitude: [f32; 2],
	/// Per-axis angular frequency in radians per second.
	pub frequency: [f32; 2],
	/// Per-axis phase in radians; x uses sine, y cosine.
	pub phase:     [f32; 2],
}

/// Smooth normalized blend of moving radial anchors. Coverage is multiplied
/// by the clamped total anchor weight, fading to transparency at their edges.
///
/// Each pixel weighs only the anchors whose support disc contains it, at most
/// 32: where more overlap within half a device px, the ones nearest
/// relative to their radius count.
#[derive(Clone, Debug, PartialEq)]
pub struct ColorField {
	/// Retained field anchors; those with a nonfinite center or a radius
	/// that is not positive and finite are ignored.
	pub anchors: Arc<[ColorAnchor]>,
	/// Animation time in seconds.
	pub time:    f32,
	/// Optional repetition grid; geometry is relative to each tile.
	pub tile:    Option<Tile>,
}

/// A vertex in a paint-local triangle mesh.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MeshVertex {
	/// Position relative to the primitive origin.
	pub position: [f32; 2],
	/// Straight-alpha vertex color.
	pub color:    Rgba,
}

/// Premultiplied barycentric color interpolation. Invalid triangles are
/// skipped.
///
/// Each pixel tests only the triangles whose antialiased edges reach it, at
/// most 64: where more meet within half a device px, the ones reaching
/// deepest count. Coverage past half a device px beyond the vertices' bounds
/// (the fringe of a needle-sharp corner) is dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct Mesh {
	/// Shared vertex storage.
	pub vertices:  Arc<[MeshVertex]>,
	/// Vertex indices, in draw order; first covering interior wins.
	/// Adjacent edge antialiasing is combined to avoid mesh seams.
	pub triangles: Arc<[[u32; 3]]>,
	/// Optional repetition grid; geometry is relative to each tile.
	pub tile:      Option<Tile>,
}

/// Clockwise gradient along a rounded rectangle; phase is measured in turns.
#[derive(Clone, Debug, PartialEq)]
pub struct Perimeter {
	/// Perimeter rectangle relative to the primitive origin.
	pub rect:  Rect,
	/// Rounded perimeter corner radii.
	pub radii: Radii,
	/// Clockwise color stops, offsets from 0 to 1.
	pub stops: Vec<Stop>,
	/// Phase offset in turns.
	pub phase: f32,
	/// Optional repetition grid; the perimeter is relative to each tile.
	pub tile:  Option<Tile>,
}

/// How a primitive's covered pixels are colored.
///
/// Gradient geometry is in logical px relative to the primitive's rect
/// top-left (for `fill`, `ring`, `mask`); for `glyphs` and `stroke`, which have
/// no rect, it is in the current coordinate space.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
	/// One color.
	Solid(Rgba),
	/// Linear gradient.
	Linear(LinearGradient),
	/// Radial gradient.
	Radial(RadialGradient),
	/// SVG gradient with its own coordinate transform, focal circle and spread.
	SvgGradient(Arc<crate::svg::SvgGradient>),
	/// Animated radial color field.
	ColorField(ColorField),
	/// Vertex-colored triangles.
	Mesh(Mesh),
	/// Gradient following a rounded perimeter.
	Perimeter(Perimeter),
}

impl From<Rgba> for Paint {
	fn from(c: Rgba) -> Self {
		Self::Solid(c)
	}
}

/// A CSS `box-shadow` entry.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Shadow {
	/// Offset `[x, y]` in logical px.
	pub offset: [f32; 2],
	/// CSS blur radius; the Gaussian sigma is `blur / 2`.
	pub blur:   f32,
	/// Spread distance (negative shrinks the shadow shape).
	pub spread: f32,
	/// Shadow color.
	pub color:  Rgba,
	/// Inset shadow (drawn inside the box) instead of an outer drop.
	pub inset:  bool,
}

/// Opaque handle to a rasterized glyph, interpreted by the [`GlyphSource`].
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GlyphKey(pub u64);

/// A glyph bitmap in device px.
#[derive(Clone, Debug, Default)]
pub struct GlyphImage {
	/// Bitmap width in device px.
	pub width:  u32,
	/// Bitmap height in device px.
	pub height: u32,
	/// Horizontal bearing: bitmap left minus pen x, device px.
	pub left:   i32,
	/// Vertical bearing: distance from the baseline up to the bitmap top, device
	/// px.
	pub top:    i32,
	/// A8 coverage rows (`width` bytes each), or premultiplied RGBA when
	/// `color`.
	pub data:   Vec<u8>,
	/// True for color (emoji) bitmaps in premultiplied RGBA.
	pub color:  bool,
}

/// Lazily rasterizes glyphs for the atlas on first use.
///
/// The atlas caches bitmaps by [`GlyphKey`] for the renderer's lifetime, so a
/// key must always name the same bitmap; switching to a source with its own
/// key space requires
/// [`Renderer::reset_caches`](crate::Renderer::reset_caches).
pub trait GlyphSource {
	/// Bitmap for `key`, or `None` for glyphs with no ink (spaces).
	fn rasterize(&mut self, key: GlyphKey) -> Option<GlyphImage>;
}

/// A positioned glyph.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GlyphInstance {
	/// Which glyph bitmap to draw.
	pub key: GlyphKey,
	/// Pen x in logical px, already aligned to the device pixel grid.
	pub x:   f32,
	/// Baseline y in logical px, already aligned to the device pixel grid.
	pub y:   f32,
}

/// Optional per-glyph animation, applied around the glyph ink center.
/// Blur is sigma in post-scale local px; missing entries use identity.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GlyphEffect {
	/// Ink translation in local px.
	pub offset:  [f32; 2],
	/// Scale about the ink center; negative components mirror the bitmap.
	pub scale:   [f32; 2],
	/// Alpha multiplier, clamped to 0..=1.
	pub opacity: f32,
	/// Gaussian sigma in post-scale local px.
	pub blur:    f32,
}

impl Default for GlyphEffect {
	fn default() -> Self {
		Self { offset: [0.0; 2], scale: [1.0; 2], opacity: 1.0, blur: 0.0 }
	}
}

/// Retains a renderer image until the last lease and scene reference are
/// dropped.
#[derive(Clone, Debug)]
pub struct ImageLease(pub(crate) Arc<ImageRetirement>);

impl ImageLease {
	/// The retained image handle.
	pub fn id(&self) -> ImageId {
		self.0.image
	}
}

#[derive(Debug)]
pub struct ImageRetirement {
	pub image: ImageId,
	pub queue: Weak<Mutex<Vec<ImageId>>>,
}

impl Drop for ImageRetirement {
	fn drop(&mut self) {
		if let Some(queue) = self.queue.upgrade() {
			queue.lock().push(self.image);
		}
	}
}

/// Handle to an image uploaded with
/// [`Renderer::upload_image`](crate::Renderer::upload_image).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct ImageId(pub(crate) u64);

/// How [`Scene::image`] reads texels between texel centers.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sampling {
	/// Bilinear filtering: smooth scaling (photos, UI images).
	#[default]
	Linear,
	/// The nearest texel: hard pixel edges when magnified (pixel-accurate
	/// zoom, pixel art).
	Nearest,
}

/// Dash pattern for [`Scene::stroke`] (SVG `stroke-dasharray` / `-dashoffset`).
#[derive(Clone, Debug, PartialEq)]
pub struct Dash {
	/// Alternating on/off lengths in logical px; odd lengths repeat twice.
	pub pattern: Vec<f32>,
	/// Distance into the pattern at the start of the line.
	pub offset:  f32,
}

/// Refraction through retained analytic geometry, without displacement-map
/// rasterization.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyticLens {
	/// Shared local geometry that defines the refracting edge.
	pub shape:    ShapeSet,
	/// Per-channel displacement strength in local px.
	pub strength: [f32; 3],
	/// Interior edge-band width in local px.
	pub band:     f32,
	/// Source Gaussian sigma in local px before refraction.
	pub pre_blur: f32,
}

/// A filter step for [`Layer::filters`] / [`Layer::backdrop`] (CSS
/// `filter` / `backdrop-filter`), applied in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Filter {
	/// Four rows on straight sRGB RGBA; fifth column is bias.
	ColorMatrix([[f32; 5]; 4]),
	/// SVG luminance masking: premultiplied sRGB luminance becomes alpha.
	/// Unlike a straight-alpha color matrix, preserves source opacity.
	LuminanceToAlpha,
	/// The layer drawn in one ink, as a glyph of a monochrome font: each
	/// pixel's coverage is its alpha less `knockout` times its sRGB
	/// luminance, so dark parts take the full ink, light parts lose that
	/// share of it and antialiased edges keep their weight; a band `stroke`
	/// wide inside the silhouette's edge keeps the full ink, so a light shape
	/// still reads as its outline. A color emoji reads like line art; dark
	/// text keeps its exact coverage.
	Monochrome {
		/// The ink.
		ink:      Rgba,
		/// The share of the ink white loses, 0 (the silhouette) to 1 (white
		/// drops out).
		knockout: f32,
		/// The outline's width in logical px (0: none).
		stroke:   f32,
	},
	/// Analytic SDF-normal refraction.
	AnalyticLens(AnalyticLens),
	/// A propagating, exponentially decaying radial distortion in local px.
	Ripple {
		/// Wave origin in the layer's local logical pixels.
		center:    [f32; 2],
		/// Elapsed time in seconds.
		time:      f32,
		/// Maximum displacement in logical pixels.
		amplitude: f32,
		/// Angular oscillation frequency in radians per second.
		frequency: f32,
		/// Exponential attenuation rate per second.
		decay:     f32,
		/// Wavefront travel speed in logical pixels per second.
		speed:     f32,
	},
	/// Spatial Gaussian sigma multiplied by normalized mask coverage.
	VariableBlur {
		/// A8 coverage or RGBA alpha mask stretched over the local filter bounds.
		mask:  ImageId,
		/// Maximum Gaussian sigma in local logical pixels, scaled by mask
		/// coverage.
		sigma: f32,
		/// Where the mask can be above zero (local px): outside it the blur
		/// leaves its input as is. `None`: anywhere. A layer whose only
		/// content is a fragment reference blurs just this area of the
		/// fragment's canvas.
		area:  Option<Rect>,
	},
	/// Curved inverse-mapped contraction from layer bounds toward a local
	/// target.
	SnapshotWarp {
		/// Normalized transition progress.
		progress:  f32,
		/// Local destination rectangle.
		target:    Rect,
		/// Finite signed bend strength; 0 is straight, 0.35 the default genie.
		curvature: f32,
	},
	/// Deterministic spatial alpha dissolve; progress 0 intact, 1 empty.
	Dissolve {
		/// Removed fraction: zero preserves the source and one makes it
		/// transparent.
		progress: f32,
		/// Stable seed selecting the spatial removal pattern.
		seed:     u32,
	},
	/// Gaussian blur with this sigma in logical px (CSS `blur(r)` has sigma
	/// `r`).
	Blur(f32),
	/// CSS `saturate()` matrix in sRGB.
	Saturate(f32),
	/// CSS `brightness()` (linear slope in sRGB).
	Brightness(f32),
	/// CSS `opacity()`.
	Opacity(f32),
	/// CSS `drop-shadow()` of the layer's alpha.
	DropShadow {
		/// Offset in logical px.
		offset: [f32; 2],
		/// Gaussian sigma in logical px.
		sigma:  f32,
		/// Shadow color.
		color:  Rgba,
	},
	/// Sticker outline: the layer's alpha dilated by `radius` (a square
	/// morphological max, two separable passes) and filled with `color`,
	/// composited under the content (source over outline). The radius
	/// rounds to whole device px, so pixel-art edges stay crisp at any
	/// scale; under one device px the filter does nothing. Grows the filter
	/// bounds by `radius`.
	Outline {
		/// Dilation radius in logical px.
		radius: f32,
		/// Outline color.
		color:  Rgba,
	},
	/// Three `feDisplacementMap`s (one scale per R, G, B output channel) using
	/// the map's R/G as x/y offsets, combined with screen blend.
	Displacement {
		/// Displacement map stretched over the backdrop shape (or layer bounds).
		map:      ImageId,
		/// Displacement scale per output channel, logical px.
		scale:    [f32; 3],
		/// Blur sigma applied to the source before displacing.
		pre_blur: f32,
	},
	/// The Doom screen wipe: the content falls down in vertical strips, each
	/// starting after its own delay and accelerating ([`crate::melt`] has
	/// the math), by whole device px. Pixels a strip left behind are
	/// transparent; content falling past the bottom is dropped.
	Melt {
		/// Timeline position, 0 (untouched) to 1 (every strip gone).
		progress: f32,
		/// Strip width in logical px.
		column:   f32,
		/// Seed of the strips' start delays.
		seed:     u32,
	},
}

/// Border / outline side style: solid, or dashes / round dots laid out along
/// the rounded perimeter with a whole number of periods per side.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum LineStyle {
	/// Continuous stroke.
	#[default]
	Solid,
	/// Dashes about three widths long (at least 2 px) with equal gaps.
	Dashed,
	/// Round dots of the side's width in diameter.
	Dotted,
}

/// `mix-blend-mode` used to composite a layer into its parent.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum BlendMode {
	/// Source-over.
	#[default]
	Normal,
	/// Multiply (exact over an opaque backdrop).
	Multiply,
	/// Screen.
	Screen,
	/// Canvas `destination-out`: erases the parent where the layer has
	/// alpha (`Cd·(1−αs)`), leaving its color out.
	DestinationOut,
	/// Multiplies the parent's premultiplied color and alpha by this
	/// layer's alpha over its entire bounds, including transparent pixels.
	DestinationIn,
	/// `plus-lighter`: adds the layer to the parent (`Cs + Cd`, clamped).
	/// Over a [`Self::DestinationOut`] knockout of the same coverage it
	/// replaces the parent's pixels instead of blending over them.
	Plus,
}

/// Gradient alpha mask for a layer (`mask-image: *-gradient(...)`), geometry
/// relative to the layer bounds' top-left.
#[derive(Clone, Debug, PartialEq)]
pub enum Mask {
	/// Linear alpha ramp.
	Linear {
		/// Offset-0 point.
		start:     [f32; 2],
		/// Offset-1 point.
		end:       [f32; 2],
		/// `(offset, alpha)` stops in ascending order.
		stops:     Vec<(f32, f32)>,
		/// Repeat the stop range along the line.
		repeating: bool,
	},
	/// Elliptical alpha ramp.
	Radial {
		/// Ellipse center.
		center:    [f32; 2],
		/// Ellipse radii.
		radius:    [f32; 2],
		/// `(offset, alpha)` stops in ascending order.
		stops:     Vec<(f32, f32)>,
		/// Repeat the stop range outward as concentric rings.
		repeating: bool,
	},
}

/// An offscreen compositing group (CSS stacking context with effects).
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
	/// Content bounds in the layer's local px; content outside is dropped.
	pub bounds:         Rect,
	/// Local px to parent px, may include perspective.
	pub transform:      glam::Mat4,
	/// Group opacity.
	pub opacity:        f32,
	/// Rounded clip on the content (local px), applied before filters.
	pub clip:           Option<(Rect, Radii)>,
	/// Shared analytic clip for content and filtered backdrop, in local px.
	pub shape:          Option<ShapeSet>,
	/// Filters applied to the rendered content, in order.
	pub filters:        Vec<Filter>,
	/// Backdrop filters applied to the parent content under `backdrop_shape`.
	pub backdrop:       Vec<Filter>,
	/// Shape (local px) the filtered backdrop is clipped to.
	pub backdrop_shape: Option<(Rect, Radii)>,
	/// Gradient alpha mask.
	pub mask:           Option<Mask>,
	/// Blend mode into the parent.
	pub blend:          BlendMode,
	/// Texels per local px of the layer's raster (device scale times the
	/// layer's screen-space scale, see [`raster_scale`](crate::raster_scale)).
	/// `None` follows the parent scale multiplied by the transform's maximum
	/// stretch. An explicit value can increase that density, not reduce it;
	/// the device texture limit still applies. Glyph bitmaps and bearings use
	/// this explicit producer density, or inherit the enclosing producer's
	/// density when absent. They retain their logical size even when vector
	/// content raises the render target's density.
	pub raster_scale:   Option<f32>,
	/// Raster translation: the layer's texel grid is shifted so local `x`
	/// maps to texel `x·scale + offset` (fractions of a texel, Chrome's
	/// `raster_translation`). With the screen translation's fractional device
	/// px here and a 1:1 raster scale, texels land exactly on device pixels.
	/// `None`: grid at local 0, and a 1:1 axis-aligned layer is nudged onto
	/// the parent's pixel grid at composite time instead.
	pub raster_offset:  Option<[f32; 2]>,
	/// Raster at exactly `raster_scale` even where the transform magnifies
	/// past it, upsampling the raster to composite. For transient motion
	/// that settles at an exact scale (a canvas held through a zoom-in
	/// gesture keeps its cached rasters instead of re-rasterizing each
	/// frame); without it an explicit density is only ever raised.
	pub raster_hold:    bool,
}

impl Layer {
	/// A plain layer over `bounds` with identity transform and no effects.
	pub const fn new(bounds: Rect) -> Self {
		Self {
			bounds,
			transform: glam::Mat4::IDENTITY,
			opacity: 1.0,
			clip: None,
			shape: None,
			filters: Vec::new(),
			backdrop: Vec::new(),
			backdrop_shape: None,
			mask: None,
			blend: BlendMode::Normal,
			raster_scale: None,
			raster_offset: None,
			raster_hold: false,
		}
	}
}

/// Identity of a [`Fragment`]: the renderer keeps one canvas per id.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FragmentId(u64);

impl FragmentId {
	/// A process-unique id (global `AtomicU64`, never 0).
	pub fn next() -> Self {
		static NEXT: AtomicU64 = AtomicU64::new(1);
		Self(NEXT.fetch_add(1, Ordering::Relaxed))
	}

	/// The raw id, for hashing and diagnostics.
	pub(crate) const fn get(self) -> u64 {
		self.0
	}
}

/// A display list recorded on its own, drawn by the renderer into a retained
/// canvas and composited wherever a scene references it (`Scene::fragment`).
#[derive(Debug)]
pub struct Fragment {
	/// The canvas identity this recording belongs to.
	pub id:      FragmentId,
	/// Bumped by the recorder whenever `scene` or `size` changes; equal
	/// versions of one id promise identical content.
	pub version: u64,
	/// Logical size; the recording is clipped to `[0, 0, size[0], size[1]]`.
	pub size:    [f32; 2],
	/// The recording, in fragment-local logical px (origin = top-left).
	pub scene:   Scene,
}

/// One recorded display-list entry.
#[derive(Clone, Debug)]
pub enum Cmd {
	PushLayer(Box<Layer>),
	PopLayer,
	PushClip(Rect, Radii),
	PopClip,
	/// Filled curves in local user coordinates.
	FillPath {
		path:      crate::Path,
		rule:      tiny_skia::FillRule,
		transform: glam::Affine2,
		paint:     Paint,
	},
	/// A geometric stroke, expanded only at final device resolution.
	StrokePath {
		path:       crate::Path,
		stroke:     Arc<tiny_skia::Stroke>,
		stroke_key: u64,
		transform:  glam::Affine2,
		paint:      Paint,
	},
	/// A curved clip, balanced by `PopClip`.
	PushPathClip {
		path:      crate::Path,
		rule:      tiny_skia::FillRule,
		transform: glam::Affine2,
	},
	FillShape {
		shape: ShapeSet,
		paint: Paint,
	},
	GlyphsEffects {
		range:   Range<usize>,
		effects: Range<usize>,
		paint:   Paint,
	},
	Fill {
		rect:  Rect,
		radii: Radii,
		paint: Paint,
	},
	Border {
		rect:   Rect,
		radii:  Radii,
		widths: [f32; 4],
		colors: [Rgba; 4],
		styles: [LineStyle; 4],
	},
	Ring {
		rect:  Rect,
		radii: Radii,
		width: f32,
		paint: Paint,
	},
	Shadow {
		rect:   Rect,
		radii:  Radii,
		shadow: Shadow,
	},
	Glyphs {
		range: Range<usize>,
		paint: Paint,
	},
	/// Immutable embedded pixels or an isolated SVG effect, evaluated lazily.
	SvgRaster {
		source:    Arc<crate::svg::DeferredSvg>,
		transform: glam::Affine2,
	},
	Image {
		rect:     Rect,
		radii:    Radii,
		image:    ImageId,
		opacity:  f32,
		sampling: Sampling,
	},
	Mask {
		rect:  Rect,
		mask:  ImageId,
		paint: Paint,
	},
	/// A 3D model rendered offscreen over `rect`, clipped to `radii`.
	Model {
		rect:  Rect,
		radii: Radii,
		model: Arc<crate::Model>,
		view:  crate::ModelView,
		state: Arc<crate::ModelState>,
	},
	Stroke {
		points:     Range<usize>,
		width:      f32,
		paint:      Paint,
		dash:       Option<Dash>,
		round_caps: bool,
	},
	/// A retained recording's local `[0, 0, size]` mapped onto `rect`; its
	/// scene (and the image leases it holds) live as long as the `Arc`.
	Fragment {
		rect:     Rect,
		fragment: Arc<Fragment>,
	},
}

/// A display list in logical px, replayed by the renderer in order.
#[derive(Clone, Debug, Default)]
pub struct Scene {
	pub(crate) cmds:          Vec<Cmd>,
	pub(crate) glyphs:        Vec<GlyphInstance>,
	pub(crate) points:        Vec<[f32; 2]>,
	pub(crate) glyph_effects: Vec<GlyphEffect>,
	pub(crate) leases:        Vec<ImageLease>,
	/// Indices of the [`Cmd::Fragment`] commands, in recording order.
	refs:                     Vec<u32>,
}

impl Scene {
	/// An empty scene.
	pub fn new() -> Self {
		Self::default()
	}

	/// Removes every command, keeping allocations.
	pub fn clear(&mut self) {
		self.cmds.clear();
		self.glyphs.clear();
		self.points.clear();
		self.glyph_effects.clear();
		self.leases.clear();
		self.refs.clear();
	}

	/// True when nothing has been recorded.
	pub const fn is_empty(&self) -> bool {
		self.cmds.is_empty()
	}

	/// Images actually sampled by recorded draws and layer filters, in
	/// recording order, referenced fragments' scenes included (at the point
	/// of reference). Handles can repeat; iteration allocates only to descend
	/// into fragments. Immutable deferred SVG sources own their
	/// renderer-local uploads; they have no externally mutable image revision
	/// to track here.
	pub fn image_dependencies(&self) -> impl Iterator<Item = ImageId> + '_ {
		ImageDependencies {
			cmds:    self.cmds.iter(),
			outer:   Vec::new(),
			filters: std::slice::Iter::default().chain(std::slice::Iter::default()),
			descend: true,
		}
	}

	/// [`Self::image_dependencies`] without entering referenced fragments:
	/// for recorders that track each fragment's own images separately.
	pub fn own_image_dependencies(&self) -> impl Iterator<Item = ImageId> + '_ {
		ImageDependencies {
			cmds:    self.cmds.iter(),
			outer:   Vec::new(),
			filters: std::slice::Iter::default().chain(std::slice::Iter::default()),
			descend: false,
		}
	}

	/// Every layer in recording order with its nesting depth (0 = top level),
	/// for inspection tools. Referenced fragments are separate recordings in
	/// their own space and are not entered.
	pub fn layers(&self) -> impl Iterator<Item = (usize, &Layer)> {
		let mut depth = 0_usize;
		self.cmds.iter().filter_map(move |cmd| match cmd {
			Cmd::PushLayer(layer) => {
				depth += 1;
				Some((depth - 1, &**layer))
			},
			Cmd::PopLayer => {
				depth = depth.saturating_sub(1);
				None
			},
			_ => None,
		})
	}

	/// Starts an offscreen group; commands until [`Self::pop_layer`] are in its
	/// local px.
	pub fn push_layer(&mut self, layer: Layer) {
		self.cmds.push(Cmd::PushLayer(Box::new(layer)));
	}

	/// Ends the innermost group.
	pub fn pop_layer(&mut self) {
		self.cmds.push(Cmd::PopLayer);
	}

	/// Intersects the clip with a rounded rect (per-fragment, anti-aliased).
	pub fn push_clip(&mut self, rect: Rect, radii: Radii) {
		self.cmds.push(Cmd::PushClip(rect, radii));
	}

	/// Restores the clip before the matching [`Self::push_clip`].
	pub fn pop_clip(&mut self) {
		self.cmds.push(Cmd::PopClip);
	}

	/// Draws `fragment`'s local `[0, 0, size]` mapped onto `rect` (current
	/// space: transforms, clips and layers around it apply as for any draw).
	pub fn fragment(&mut self, rect: Rect, fragment: &Arc<Fragment>) {
		self.refs.push(self.cmds.len() as u32);
		self
			.cmds
			.push(Cmd::Fragment { rect, fragment: fragment.clone() });
	}

	/// The fragments this scene references (not those nested in them), in
	/// recording order: one per [`Cmd::Fragment`], without walking the rest.
	pub(crate) fn fragments(&self) -> impl Iterator<Item = &Arc<Fragment>> {
		self
			.refs
			.iter()
			.filter_map(|&i| match &self.cmds[i as usize] {
				Cmd::Fragment { fragment, .. } => Some(fragment),
				_ => None,
			})
	}

	/// Commands up to and including the last [`Cmd::Fragment`]: all a walk
	/// for fragment references needs (empty without any).
	pub(crate) fn cmds_to_last_fragment(&self) -> &[Cmd] {
		match self.refs.last() {
			Some(&i) => &self.cmds[..=i as usize],
			None => &[],
		}
	}

	/// Keeps an image alive for all recorded draws until this scene is cleared.
	pub fn retain_image(&mut self, lease: &ImageLease) {
		if !self.leases.iter().any(|l| Arc::ptr_eq(&l.0, &lease.0)) {
			self.leases.push(lease.clone());
		}
	}

	/// Fills retained curves. Paint coordinates are local path user coordinates,
	/// not offsets from the path's bounding box. Open contours close implicitly.
	pub fn fill_path(
		&mut self,
		path: &crate::Path,
		rule: tiny_skia::FillRule,
		transform: glam::Affine2,
		paint: &Paint,
	) {
		self
			.cmds
			.push(Cmd::FillPath { path: path.clone(), rule, transform, paint: paint.clone() });
	}

	/// Strokes retained curves with local-space caps, joins, miter and dashes,
	/// then transforms the outline (including nonuniform scale and reflection).
	pub fn stroke_path(
		&mut self,
		path: &crate::Path,
		stroke: &tiny_skia::Stroke,
		transform: glam::Affine2,
		paint: &Paint,
	) {
		if stroke.width <= 0.0 || !stroke.width.is_finite() {
			return;
		}
		let (stroke, stroke_key) = path.stroke_style(stroke);
		self.stroke_path_styled(path, &stroke, stroke_key, transform, paint);
	}

	/// [`Self::stroke_path`] with a style of positive finite width that
	/// `path` interned already (`Path::stroke_style`), for retained drawings
	/// that stroke it every build.
	pub(crate) fn stroke_path_styled(
		&mut self,
		path: &crate::Path,
		stroke: &Arc<tiny_skia::Stroke>,
		stroke_key: u64,
		transform: glam::Affine2,
		paint: &Paint,
	) {
		self.cmds.push(Cmd::StrokePath {
			path: path.clone(),
			stroke: Arc::clone(stroke),
			stroke_key,
			transform,
			paint: paint.clone(),
		});
	}

	/// Intersects the clip with retained curves, balanced by [`Self::pop_clip`].
	pub fn push_path_clip(
		&mut self,
		path: &crate::Path,
		rule: tiny_skia::FillRule,
		transform: glam::Affine2,
	) {
		self
			.cmds
			.push(Cmd::PushPathClip { path: path.clone(), rule, transform });
	}

	/// Fills a retained smooth-union analytic shape.
	pub fn fill_shape(&mut self, shape: &ShapeSet, paint: &Paint) {
		self
			.cmds
			.push(Cmd::FillShape { shape: shape.clone(), paint: paint.clone() });
	}

	/// Draws glyphs with optional per-glyph effects without changing static
	/// glyph instances.
	pub fn glyphs_effects(
		&mut self,
		glyphs: &[GlyphInstance],
		effects: &[GlyphEffect],
		paint: &Paint,
	) {
		if effects.is_empty() {
			self.glyphs(glyphs, paint);
			return;
		}
		let start = self.glyphs.len();
		let effect_start = self.glyph_effects.len();
		self.glyphs.extend_from_slice(glyphs);
		self
			.glyph_effects
			.extend_from_slice(&effects[..effects.len().min(glyphs.len())]);
		self.cmds.push(Cmd::GlyphsEffects {
			range:   start..self.glyphs.len(),
			effects: effect_start..self.glyph_effects.len(),
			paint:   paint.clone(),
		});
	}

	/// Fills a rounded rect.
	pub fn fill(&mut self, rect: Rect, radii: Radii, paint: &Paint) {
		self
			.cmds
			.push(Cmd::Fill { rect, radii, paint: paint.clone() });
	}

	/// CSS border: per-side widths, colors and styles `[t, r, b, l]`, corners
	/// split along the diagonal.
	pub fn border(
		&mut self,
		rect: Rect,
		radii: Radii,
		widths: [f32; 4],
		colors: [Rgba; 4],
		styles: [LineStyle; 4],
	) {
		self
			.cmds
			.push(Cmd::Border { rect, radii, widths, colors, styles });
	}

	/// A uniform-width rim just inside `rect` filled with `paint` (gradient
	/// borders).
	pub fn ring(&mut self, rect: Rect, radii: Radii, width: f32, paint: &Paint) {
		self
			.cmds
			.push(Cmd::Ring { rect, radii, width, paint: paint.clone() });
	}

	/// A box shadow of the box `rect`/`radii`: the border box for outer
	/// shadows, the padding box for inset shadows.
	pub fn shadow(&mut self, rect: Rect, radii: Radii, shadow: &Shadow) {
		self.cmds.push(Cmd::Shadow { rect, radii, shadow: *shadow });
	}

	/// A glyph run painted with `paint` (solid, or a gradient for
	/// `background-clip:text`).
	pub fn glyphs(&mut self, glyphs: &[GlyphInstance], paint: &Paint) {
		let start = self.glyphs.len();
		self.glyphs.extend_from_slice(glyphs);
		self
			.cmds
			.push(Cmd::Glyphs { range: start..self.glyphs.len(), paint: paint.clone() });
	}

	/// [`Self::glyphs`], joined to the last command when that is a glyph run
	/// painted with `paint`: one draw paints both, in the same order. The
	/// caller decides which runs to join (adjacent runs of one text line,
	/// say), since a joined run is damaged and culled as one.
	pub fn extend_glyphs(&mut self, glyphs: &[GlyphInstance], paint: &Paint) {
		if let Some(Cmd::Glyphs { range, paint: last }) = self.cmds.last_mut()
			&& range.end == self.glyphs.len()
			&& last == paint
		{
			self.glyphs.extend_from_slice(glyphs);
			range.end = self.glyphs.len();
			return;
		}
		self.glyphs(glyphs, paint);
	}

	/// Records immutable SVG pixels without decoding or allocating a texture.
	pub(crate) fn svg_raster(
		&mut self,
		source: &Arc<crate::svg::DeferredSvg>,
		transform: glam::Affine2,
	) {
		self
			.cmds
			.push(Cmd::SvgRaster { source: source.clone(), transform });
	}

	/// An uploaded image stretched over `rect`, clipped to `radii`, its
	/// texels read with `sampling`.
	pub fn image(
		&mut self,
		rect: Rect,
		radii: Radii,
		image: ImageId,
		opacity: f32,
		sampling: Sampling,
	) {
		self
			.cmds
			.push(Cmd::Image { rect, radii, image, opacity, sampling });
	}

	/// `model` seen through `view` as `state` has it now, rendered over
	/// `rect` (clip space spans the rect) and clipped to `radii`. 3D figures
	/// and model viewers call it; the renderer keeps the model's GPU data and
	/// its last render while the model, view, state version and size hold.
	pub fn model(
		&mut self,
		rect: Rect,
		radii: Radii,
		model: &Arc<crate::Model>,
		view: &crate::ModelView,
		state: &Arc<crate::ModelState>,
	) {
		self.cmds.push(Cmd::Model {
			rect,
			radii,
			model: model.clone(),
			view: *view,
			state: state.clone(),
		});
	}

	/// Coverage from an A8 image stretched over `rect`, times `paint`.
	pub fn mask(&mut self, rect: Rect, mask: ImageId, paint: &Paint) {
		self
			.cmds
			.push(Cmd::Mask { rect, mask, paint: paint.clone() });
	}

	/// An anti-aliased polyline with round joins, optional dashes and round
	/// caps.
	pub fn stroke(
		&mut self,
		points: &[[f32; 2]],
		width: f32,
		paint: &Paint,
		dash: Option<Dash>,
		round_caps: bool,
	) {
		let start = self.points.len();
		self.points.extend_from_slice(points);
		self.cmds.push(Cmd::Stroke {
			points: start..self.points.len(),
			width,
			paint: paint.clone(),
			dash,
			round_caps,
		});
	}
}

/// [`Scene::image_dependencies`]: a depth-first walk over a scene's commands
/// and, at each reference, the referenced fragment's commands.
struct ImageDependencies<'a> {
	/// Commands still to visit at the current depth.
	cmds:    std::slice::Iter<'a, Cmd>,
	/// Suspended command iterators of the enclosing scenes.
	outer:   Vec<std::slice::Iter<'a, Cmd>>,
	/// Filters and backdrop filters of the last visited layer.
	filters: std::iter::Chain<std::slice::Iter<'a, Filter>, std::slice::Iter<'a, Filter>>,
	/// Whether referenced fragments' commands are visited.
	descend: bool,
}

impl Iterator for ImageDependencies<'_> {
	type Item = ImageId;

	fn next(&mut self) -> Option<ImageId> {
		loop {
			for filter in self.filters.by_ref() {
				match filter {
					Filter::Displacement { map, .. } => return Some(*map),
					Filter::VariableBlur { mask, .. } => return Some(*mask),
					_ => {},
				}
			}
			let Some(cmd) = self.cmds.next() else {
				self.cmds = self.outer.pop()?;
				continue;
			};
			match cmd {
				Cmd::Image { image, .. } => return Some(*image),
				Cmd::Mask { mask, .. } => return Some(*mask),
				Cmd::PushLayer(layer) => self.filters = layer.filters.iter().chain(&layer.backdrop),
				Cmd::Fragment { fragment, .. } if self.descend => {
					let inner = fragment.scene.cmds.iter();
					self.outer.push(std::mem::replace(&mut self.cmds, inner));
				},
				_ => {},
			}
		}
	}
}

#[cfg(test)]
mod shape_tests {
	use super::*;

	#[test]
	fn empty_and_nonfinite_geometry_cannot_expand_a_layer() {
		let invalid = Shape {
			rect:     Rect::new(f32::NAN, 0.0, 5.0, 5.0),
			radii:    Radii::ZERO,
			exponent: 2.0,
		};
		assert!(ShapeSet::new(vec![invalid], 12.0).bounds().is_empty());
		assert!(ShapeSet::new(Vec::<Shape>::new(), 12.0).bounds().is_empty());
		let valid = Shape { rect: Rect::new(10.0, 20.0, 5.0, 6.0), ..invalid };
		assert_eq!(ShapeSet::new(vec![invalid, valid], f32::INFINITY).bounds(), valid.rect);
	}

	#[test]
	fn smooth_union_bounds_include_accumulated_bulge() {
		let shape =
			Shape { rect: Rect::new(0.0, 0.0, 10.0, 10.0), radii: Radii::ZERO, exponent: 2.0 };
		let set = ShapeSet::new(vec![shape; 16], 8.0);
		// Each fold can lower signed distance by at most k/4.
		let mut distance = 0.0_f32;
		for _ in 1..16 {
			let h = (0.5 + 0.5 * -distance / 8.0).clamp(0.0, 1.0);
			distance = distance * h - 8.0 * h * (1.0 - h);
		}
		let bounds = set.bounds();
		assert!(bounds.x <= distance && bounds.right() >= 10.0 - distance);
		assert_eq!(ShapeSet::new(vec![shape; 16], 0.0).bounds(), shape.rect);
	}
}
