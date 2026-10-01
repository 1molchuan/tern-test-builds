//! Display list: the drawing vocabulary the page's CSS needs, recorded in
//! logical (CSS) px and replayed by [`Renderer`](crate::Renderer).

use std::ops::Range;

use stencil_color::Rgba;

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

/// Background tiling for a gradient paint (`background-size` /
/// `background-position` with `repeat`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Tile {
	/// Tile grid origin, relative to the primitive (see [`Paint`]).
	pub origin: [f32; 2],
	/// Tile size in logical px.
	pub size:   [f32; 2],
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

/// `radial-gradient()` with an explicit ellipse.
#[derive(Clone, Debug, PartialEq)]
pub struct RadialGradient {
	/// Ellipse center.
	pub center: [f32; 2],
	/// Ellipse radii `[rx, ry]` (offset 1 lies on this ellipse).
	pub radius: [f32; 2],
	/// Color stops in ascending offset order.
	pub stops:  Vec<Stop>,
	/// Optional tiling; geometry is then relative to each tile's top-left.
	pub tile:   Option<Tile>,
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

/// A filter step for [`Layer::filters`] / [`Layer::backdrop`] (CSS
/// `filter` / `backdrop-filter`), applied in order.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Filter {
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
		start: [f32; 2],
		/// Offset-1 point.
		end:   [f32; 2],
		/// `(offset, alpha)` stops in ascending order.
		stops: Vec<(f32, f32)>,
	},
	/// Elliptical alpha ramp.
	Radial {
		/// Ellipse center.
		center: [f32; 2],
		/// Ellipse radii.
		radius: [f32; 2],
		/// `(offset, alpha)` stops in ascending order.
		stops:  Vec<(f32, f32)>,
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
	/// `None` rasterizes at the parent surface's scale. Content inside should
	/// be produced for this scale (glyph sizes, pixel snapping).
	pub raster_scale:   Option<f32>,
	/// Raster translation: the layer's texel grid is shifted so local `x`
	/// maps to texel `x·scale + offset` (fractions of a texel, Chrome's
	/// `raster_translation`). With the screen translation's fractional device
	/// px here and a 1:1 raster scale, texels land exactly on device pixels.
	/// `None`: grid at local 0, and a 1:1 axis-aligned layer is nudged onto
	/// the parent's pixel grid at composite time instead.
	pub raster_offset:  Option<[f32; 2]>,
}

impl Layer {
	/// A plain layer over `bounds` with identity transform and no effects.
	pub const fn new(bounds: Rect) -> Self {
		Self {
			bounds,
			transform: glam::Mat4::IDENTITY,
			opacity: 1.0,
			clip: None,
			filters: Vec::new(),
			backdrop: Vec::new(),
			backdrop_shape: None,
			mask: None,
			blend: BlendMode::Normal,
			raster_scale: None,
			raster_offset: None,
		}
	}
}

/// One recorded display-list entry.
#[derive(Clone, Debug)]
pub enum Cmd {
	PushLayer(Box<Layer>),
	PopLayer,
	PushClip(Rect, Radii),
	PopClip,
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
	Stroke {
		points:     Range<usize>,
		width:      f32,
		paint:      Paint,
		dash:       Option<Dash>,
		round_caps: bool,
	},
}

/// A display list in logical px, replayed by the renderer in order.
#[derive(Clone, Debug, Default)]
pub struct Scene {
	pub(crate) cmds:   Vec<Cmd>,
	pub(crate) glyphs: Vec<GlyphInstance>,
	pub(crate) points: Vec<[f32; 2]>,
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
	}

	/// True when nothing has been recorded.
	pub const fn is_empty(&self) -> bool {
		self.cmds.is_empty()
	}

	/// Every layer in recording order with its nesting depth (0 = top level),
	/// for inspection tools.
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
