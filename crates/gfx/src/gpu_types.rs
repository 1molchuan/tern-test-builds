//! `#[repr(C)]` mirrors of the WGSL structs in `shaders/`.

use bytemuck::{Pod, Zeroable};
use stencil_color::PremulRgba;

/// Sentinel for "no index" in `u32` fields (no gradient, no clip, no extra
/// data).
pub const NONE: u32 = u32::MAX;

/// Primitive kinds understood by `fs_prim`.
pub mod kind {
	/// Rounded rect fill, ring or border.
	pub const RRECT: u32 = 0;
	/// Outer or inset box shadow.
	pub const SHADOW: u32 = 1;
	/// A8 glyph from the mono atlas.
	pub const GLYPH: u32 = 2;
	/// Premultiplied RGBA glyph from the color atlas.
	pub const GLYPH_COLOR: u32 = 3;
	/// Image texture (group 1) in a rounded rect.
	pub const IMAGE: u32 = 4;
	/// A8 coverage texture (group 1) times paint.
	pub const MASK: u32 = 5;
	/// One tile of a polyline stroke.
	pub const STROKE: u32 = 6;
	/// Analytic smooth-union shape.
	pub const SHAPE: u32 = 7;
	pub const GLYPH_EFFECT: u32 = 8;
	pub const GLYPH_COLOR_EFFECT: u32 = 9;
	/// Binned retained path fill or expanded stroke.
	pub const PATH: u32 = 10;
}

/// Filter pass modes understood by `fs_filter`.
pub mod fmode {
	/// Texel copy (surface blit).
	pub const COPY: u32 = 0;
	/// Bilinear resample (down/upsampling).
	pub const RESAMPLE: u32 = 1;
	/// One direction of a separable Gaussian.
	pub const BLUR: u32 = 2;
	/// Color matrix on unpremultiplied values.
	pub const MATRIX: u32 = 3;
	/// Backdrop region extraction with mirrored margins.
	pub const EXTRACT: u32 = 4;
	/// Source alpha times a premultiplied color.
	pub const TINT: u32 = 5;
	/// Source over an offset auxiliary texture.
	pub const MERGE: u32 = 6;
	/// Three-channel displacement map.
	pub const DISPLACE: u32 = 7;
	/// Constant color (clearing scissored damage).
	pub const FILL: u32 = 8;
	/// Doom screen wipe strips ([`crate::melt`]).
	pub const MELT: u32 = 9;
	pub const ANALYTIC_LENS: u32 = 10;
	pub const RIPPLE: u32 = 11;
	pub const VARIABLE_BLUR: u32 = 12;
	pub const SNAPSHOT_WARP: u32 = 13;
	pub const DISSOLVE: u32 = 14;
	/// Premultiplied sRGB luminance as alpha for SVG masks.
	pub const LUMINANCE_TO_ALPHA: u32 = 15;
	/// One direction of the outline's separable max filter on alpha.
	pub const DILATE: u32 = 16;
	/// One ink, light parts knocked out ([`crate::Filter::Monochrome`]).
	pub const MONOCHROME: u32 = 17;
	/// Texel copy into an inset surface; v0.xy is the target origin.
	pub const COPY_OFFSET: u32 = 18;
}

/// Per-pass uniforms for the primitive and composite pipelines (256-byte
/// slots).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
pub struct Globals {
	/// Logical px at the target's top-left texel.
	pub origin: [f32; 2],
	/// Target extent in device px.
	pub size:   [f32; 2],
	/// Device px per logical px.
	pub scale:  f32,
	/// Edge coverage ramp slope per device px (`edge_cov` in
	/// `common.wgsl`; [`crate::Renderer::set_options`]).
	pub edge:   f32,
	/// Padding to 32 bytes.
	pub pad:    [f32; 2],
}

/// One instance of the primitive uber-shader (128 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
pub struct Prim {
	/// Quad to rasterize (x, y, w, h), surface logical px.
	pub quad:  [f32; 4],
	/// Shape rect.
	pub rect:  [f32; 4],
	/// Radii tl.xy, tr.xy.
	pub r0:    [f32; 4],
	/// Radii br.xy, bl.xy.
	pub r1:    [f32; 4],
	/// Kind-specific parameters.
	pub p0:    [f32; 4],
	/// Kind-specific parameters.
	pub p1:    [f32; 4],
	/// Solid color.
	pub color: PremulRgba,
	/// One of [`kind`].
	pub kind:  u32,
	/// Data index of a gradient, or [`NONE`] for `color`.
	pub paint: u32,
	/// Data index of the clip, or [`NONE`].
	pub clip:  u32,
	/// Kind-specific data index.
	pub extra: u32,
}

/// One layer or backdrop composite instance (192 bytes).
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
pub struct Comp {
	/// Local px to parent logical px (column-major 4x4).
	pub m:      [f32; 16],
	/// Local quad to rasterize.
	pub quad:   [f32; 4],
	/// Modes 0 and 2: local rect the texture's used extent covers (2 masks
	/// the destination). Modes 1 and 3: parent device rect of a backdrop
	/// texture (3 clears what the backdrop composite replaces).
	pub src:    [f32; 4],
	/// Coverage shape (local); `w <= 0` means none.
	pub shape:  [f32; 4],
	/// Shape radii tl.xy, tr.xy.
	pub sr0:    [f32; 4],
	/// Shape radii br.xy, bl.xy.
	pub sr1:    [f32; 4],
	/// Mask geometry (local): linear `x0 y0 x1 y1` or radial `cx cy rx ry`.
	pub mask:   [f32; 4],
	/// Opacity, mode, clip data index (-1 none), mask kind (0 none, 1 linear, 2
	/// radial).
	pub params: [f32; 4],
	/// Used-extent / texture-size ratio (xy), mask stop data index, mask stop
	/// count.
	pub extra:  [f32; 4],
}

/// Uniforms for one filter pass (exactly one 256-byte slot).
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct FParams {
	/// One of [`fmode`].
	pub mode:  u32,
	/// Mode-specific integer (blur radius).
	pub n:     i32,
	/// Mode-specific flags.
	pub flags: u32,
	/// Padding.
	pub pad:   u32,
	/// Mode-specific vectors.
	pub v:     [[f32; 4]; 15],
}

impl FParams {
	/// Zeroed parameters for `mode`.
	pub const fn new(mode: u32) -> Self {
		Self { mode, n: 0, flags: 0, pad: 0, v: [[0.0; 4]; 15] }
	}
}

/// Flags of [`TurbulenceParams::flags`].
pub mod turbulence {
	/// `fractalNoise` (else `turbulence`).
	pub const FRACTAL: u32 = 1;
	/// `stitchTiles="stitch"` over a nonempty tile.
	pub const STITCH: u32 = 2;
	/// The noise is linearRGB (the `feTurbulence`'s
	/// `color-interpolation-filters`).
	pub const LINEAR: u32 = 4;
	/// An `feColorMatrix` follows.
	pub const MATRIX: u32 = 8;
	/// The color matrix runs in linearRGB.
	pub const MATRIX_LINEAR: u32 = 16;
}

/// Uniforms of `shaders/turbulence.wgsl`: one render of an SVG noise
/// filter ([`crate::svg::Turbulence::params`]).
#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
pub struct TurbulenceParams {
	/// Device px from the SVG origin to the target's top-left texel corner.
	pub offset:    [f32; 2],
	/// Device px per user unit.
	pub scale:     f32,
	/// Octaves to sum.
	pub octaves:   u32,
	/// Base frequency (stitch-adjusted when stitching).
	pub freq:      [f32; 2],
	/// Skia's stitch data: the stitch tile's lattice width and height.
	pub stitch:    [f32; 2],
	/// [`turbulence`] flags.
	pub flags:     u32,
	/// Padding.
	pub pad:       [u32; 3],
	/// Color matrix columns, multiplying straight RGBA.
	pub matrix:    [[f32; 4]; 4],
	/// Color matrix offsets.
	pub bias:      [f32; 4],
	/// Skia's lattice permutation, four bytes per word (little-endian).
	pub selector:  [[u32; 4]; 16],
	/// Skia's gradients, channel-major: x and y as 16-bit fixed point,
	/// x in the low half of each word.
	pub gradients: [[u32; 4]; 256],
}

const _: () = assert!(size_of::<Prim>() == 128);
const _: () = assert!(size_of::<Comp>() == 192);
const _: () = assert!(size_of::<Globals>() == 32);
const _: () = assert!(size_of::<FParams>() == 256);
const _: () = assert!(size_of::<TurbulenceParams>() == 4480);
