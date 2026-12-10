//! Image codecs shared by every crate.
//!
//! The one implementation of each image concern the apps need:
//!
//! - **Stills** ([`decode`]): PNG (every color type and depth), JPEG (JFIF
//!   YCbCr, grayscale, RGB and Adobe CMYK/YCCK), GIF (the first frame composed
//!   on its logical screen), WebP (lossy or lossless), BMP (palettes, 16- to
//!   32-bit masks, RLE), ICO (its largest image, PNG or DIB with its mask) and
//!   TIFF (the first image: strips or tiles, uncompressed, `PackBits`, LZW or
//!   Deflate; gray, palette, RGB or CMYK, with alpha), AVIF (AV1 stills with
//!   their alpha image, 8 to 12 bits) and PSD (the flattened composite). Each
//!   produces a [`Bitmap`] of straight-alpha sRGB [`Rgba8`] pixels, turned
//!   upright by the file's EXIF orientation ([`Orientation`]) the way browsers
//!   show it.
//! - **Textures** ([`decode`]) as 3D models reference them: TGA, Radiance HDR,
//!   DDS, KTX, KTX2 and Basis Universal, with every block compression GPUs
//!   sample (BC1–BC7, ETC1/ETC2/EAC, ASTC, Basis ETC1S and UASTC) and KTX2
//!   supercompression (Zstandard, zlib, `BasisLZ`). High-dynamic-range texels
//!   (BC6H, float formats, HDR) are tone-mapped to 8-bit sRGB; the first mip
//!   level of the first layer or cube face is the image.
//! - **Previews** ([`thumbnail`], [`decode_reduced`]): a JPEG's embedded EXIF
//!   thumbnail, and a JPEG decoded at ½, ¼ or ⅛ size by DCT scaling, far faster
//!   than the full decode, for showing a fitted picture while the full
//!   resolution decodes. A JPEG with restart markers decodes (full or reduced)
//!   on several threads.
//! - **Animations** ([`decode_frames`]): every frame of a GIF, APNG or animated
//!   WebP, composited onto the full canvas (disposal and blending applied), so
//!   each [`Frame`] is ready to display. Stills come through as one frame, so a
//!   viewer needs one code path.
//! - **Metadata** ([`info`]): size, depth, color type, density, frame count and
//!   duration, ICC profile name, orientation and the photographic EXIF fields,
//!   read from the headers without decoding a pixel. EXIF is read by a small
//!   bounds-checked TIFF reader (`exif`), ICC names by an equally small tag
//!   reader (`icc`).
//! - **Upload preparation** ([`Bitmap::premultiply`], [`mips`], [`halve`],
//!   [`tile`]): premultiplied alpha, a box-filtered mip pyramid and tiles no
//!   larger than a GPU texture.
//! - **Encoding** ([`encode_png`], [`encode_jpeg`], [`encode_bmp`]): RGBA8 PNG,
//!   baseline JPEG (4:2:0, the standard's tables) and uncompressed BMP (24-bit,
//!   or 32-bit with alpha) for images an app writes out.
//!
//! Every decoder checks the header's size against caller-chosen [`Limits`]
//! before allocating any pixels, so untrusted input (clipboard contents,
//! terminal escape codes, repository files, downloads) cannot demand
//! unbounded memory. Decoding is synchronous: viewers call it on a worker.
//!
//! # Example
//! ```
//! use stencil_color::Rgba8;
//! use stencil_image::{Format, Limits, decode, encode_png};
//!
//! let mut png = Vec::new();
//! encode_png(1, 1, &[Rgba8::new(255, 0, 0, 128)], &mut png).unwrap();
//! let format = Format::sniff(&png).unwrap();
//! let bitmap = decode(format, &png, Limits::NONE).unwrap();
//! assert_eq!((bitmap.width, bitmap.height), (1, 1));
//! assert_eq!(bitmap.pixels, [Rgba8::new(255, 0, 0, 128)]);
//! ```

mod ani;
#[cfg(target_vendor = "apple")]
mod apple;
mod astc;
mod avif;
mod basis;
mod bcn;
mod bmp;
pub mod ccitt;
mod dds;
mod decode;
mod encode;
mod etc;
mod exif;
mod exr;
mod farbfeld;
mod frames;
mod hdr;
mod i18n;
mod icc;
mod icns;
mod ico;
mod info;
mod jp2;
mod jpeg;
mod jxl;
mod ktx;
mod mips;
mod netpbm;
mod orient;
mod pcx;
mod psd;
mod qoi;
mod raw;
mod sgi;
mod sunras;
mod texture;
mod tga;
mod tiff;
mod tile;
mod wbmp;
mod xbm;
mod xpm;

#[cfg(target_vendor = "apple")]
pub use apple::decode_system;
pub use decode::{decode, decode_page};
pub use encode::{
	encode_bmp, encode_jpeg, encode_png, encode_png_at_scale, pixels_per_meter, write_png,
};
pub use frames::{Blend, Dispose, Frame, Frames, decode_frames};
pub use info::{ColorType, Info, components, info, info_page, page_count, read as read_info};
pub use jpeg::{Reduced, decode_reduced, thumbnail};
pub use mips::{halve, halve_premul, mips};
pub use orient::{Orientation, orient};
use stencil_color::{PremulRgba8, Rgba8};
pub use tile::{Tile, tile};

/// A raster image: rows of pixels of type `P`, straight-alpha [`Rgba8`] by
/// default ([`PremulBitmap`] for premultiplied pixels ready to upload).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bitmap<P = Rgba8> {
	/// Width in px (never zero for a decoded image).
	pub width:  u32,
	/// Height in px (never zero for a decoded image).
	pub height: u32,
	/// Rows top to bottom, `width × height` pixels.
	pub pixels: Vec<P>,
}

/// A bitmap of premultiplied pixels for mip pyramids and GPU uploads.
pub type PremulBitmap = Bitmap<PremulRgba8>;

impl<P: Copy> Bitmap<P> {
	/// The pixel at `(x, y)`.
	///
	/// # Panics
	/// When `(x, y)` lies outside the bitmap.
	pub fn pixel(&self, x: u32, y: u32) -> P {
		assert!(x < self.width && y < self.height, "pixel ({x}, {y}) outside the bitmap");
		self.pixels[y as usize * self.width as usize + x as usize]
	}

	/// A copy of the pixels inside `rect`, clamped to the bitmap (empty when
	/// `rect` misses it).
	pub fn crop(&self, rect: PixelRect) -> Self {
		let rect = rect.intersect(PixelRect::new(0, 0, self.width, self.height));
		let (x, w) = (rect.x as usize, rect.width as usize);
		let mut pixels = Vec::with_capacity(w * rect.height as usize);
		for row in self
			.pixels
			.chunks_exact(self.width as usize)
			.skip(rect.y as usize)
			.take(rect.height as usize)
		{
			pixels.extend_from_slice(&row[x..x + w]);
		}
		Self { width: rect.width, height: rect.height, pixels }
	}
}

impl Bitmap<Rgba8> {
	/// The bitmap with its color channels multiplied by alpha, converted in
	/// place (no allocation).
	pub fn premultiply(self) -> PremulBitmap {
		let mut pixels: Vec<PremulRgba8> = bytemuck::allocation::cast_vec(self.pixels);
		for px in &mut pixels {
			*px = Rgba8(px.0).premultiply();
		}
		Bitmap { width: self.width, height: self.height, pixels }
	}
}

impl PremulBitmap {
	/// The bitmap with its color channels divided by alpha (straight alpha,
	/// what PNG files and clipboards hold), converted in place (no
	/// allocation).
	pub fn unpremultiply(self) -> Bitmap {
		let mut pixels: Vec<Rgba8> = bytemuck::allocation::cast_vec(self.pixels);
		for px in &mut pixels {
			*px = PremulRgba8(px.0).unpremultiply();
		}
		Bitmap { width: self.width, height: self.height, pixels }
	}
}

/// A rectangle of whole pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PixelRect {
	/// Left edge, in px.
	pub x:      u32,
	/// Top edge, in px.
	pub y:      u32,
	/// Width in px.
	pub width:  u32,
	/// Height in px.
	pub height: u32,
}

impl PixelRect {
	/// The rectangle at `(x, y)` of `width × height` px.
	pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
		Self { x, y, width, height }
	}

	/// Whether the rectangle covers no pixel.
	pub const fn is_empty(self) -> bool {
		self.width == 0 || self.height == 0
	}

	/// The pixels both rectangles cover (empty, at the origin, when they are
	/// disjoint).
	pub fn intersect(self, other: Self) -> Self {
		let x0 = self.x.max(other.x);
		let y0 = self.y.max(other.y);
		let x1 = self
			.x
			.saturating_add(self.width)
			.min(other.x.saturating_add(other.width));
		let y1 = self
			.y
			.saturating_add(self.height)
			.min(other.y.saturating_add(other.height));
		if x1 <= x0 || y1 <= y0 {
			Self::default()
		} else {
			Self::new(x0, y0, x1 - x0, y1 - y0)
		}
	}
}

/// The raster formats [`decode`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
	/// PNG, including APNG animations.
	Png,
	/// JPEG.
	Jpeg,
	/// GIF, still or animated.
	Gif,
	/// WebP: lossy or lossless, still or animated.
	Webp,
	/// BMP (Windows bitmap).
	Bmp,
	/// ICO (Windows icon): its largest image.
	Ico,
	/// TIFF: its first image.
	Tiff,
	/// TGA (Truevision Targa).
	Tga,
	/// DDS (Microsoft's `DirectDraw` Surface): the first mip level of its first
	/// layer.
	Dds,
	/// KTX (Khronos texture, version 1): the first mip level of its first
	/// layer.
	Ktx,
	/// KTX2: the first mip level of its first layer.
	Ktx2,
	/// Basis Universal (`.basis`): its first image.
	Basis,
	/// AVIF: the primary image.
	Avif,
	/// PSD or PSB (Photoshop): the flattened composite.
	Psd,
	/// Radiance HDR (RGBE), tone-mapped.
	Hdr,
	/// HEIC / HEIF (High Efficiency Image Format): decoded through `ImageIO` on
	/// Apple targets.
	Heif,
	/// JPEG 2000 (JP2/JPX containers and raw J2K/J2C codestreams).
	Jp2,
	/// CUR (Windows cursor): its largest image.
	Cur,
	/// ICNS (Apple icon image): its largest decodable entry.
	Icns,
	/// ANI (Windows animated cursor): RIFF `ACON` frames.
	Ani,
	/// PCX (`ZSoft` PC Paintbrush).
	Pcx,
	/// SGI RGB (Silicon Graphics image).
	Sgi,
	/// Sun Raster.
	SunRas,
	/// XBM (X11 Bitmap).
	Xbm,
	/// XPM (X11 Pixmap).
	Xpm,
	/// WBMP (Wireless Bitmap).
	Wbmp,
	/// Netpbm (PBM, PGM, PPM and PAM).
	Netpbm,
	/// PFM (Portable `FloatMap`), tone-mapped.
	Pfm,
	/// QOI (Quite OK Image).
	Qoi,
	/// Farbfeld (16-bit RGBA).
	Farbfeld,
	/// Camera RAW (DNG, CR2, CR3, NEF, ARW, ORF, RW2, PEF, SRW, RAF): its
	/// largest embedded JPEG preview.
	Raw,
	/// JPEG XL (bare codestreams and `ISO-BMFF` containers, still or animated).
	Jxl,
	/// `OpenEXR` (HDR scanline and tiled images), tone-mapped.
	Exr,
}

impl Format {
	/// Every raster format this build decodes.
	pub const ALL: &[Self] = &[
		Self::Png,
		Self::Jpeg,
		Self::Gif,
		Self::Webp,
		Self::Bmp,
		Self::Ico,
		Self::Tiff,
		Self::Tga,
		Self::Dds,
		Self::Ktx,
		Self::Ktx2,
		Self::Basis,
		Self::Avif,
		Self::Psd,
		Self::Hdr,
		#[cfg(target_vendor = "apple")]
		Self::Heif,
		Self::Jp2,
		Self::Cur,
		Self::Icns,
		Self::Ani,
		Self::Pcx,
		Self::Sgi,
		Self::SunRas,
		Self::Xbm,
		Self::Xpm,
		Self::Wbmp,
		Self::Netpbm,
		Self::Pfm,
		Self::Qoi,
		Self::Farbfeld,
		Self::Raw,
		Self::Jxl,
		Self::Exr,
	];

	/// Whether this build has a decoder for `self` ([`Self::Heif`] decodes
	/// through `ImageIO` on Apple targets only).
	pub const fn is_supported(self) -> bool {
		match self {
			Self::Heif => cfg!(target_vendor = "apple"),
			_ => true,
		}
	}

	/// Whether `bytes` start with an `ftyp` box naming a HEIC/HEIF brand
	/// (`heic`, `heix`, `hevc`, `hevx`, `heim`, `heis`, `hevm`, `hevs`,
	/// `mif1`, `msf1`) and not an AVIF brand.
	pub fn is_heif(bytes: &[u8]) -> bool {
		!avif::sniff(bytes)
			&& avif::ftyp_has(bytes, &[
				b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1",
				b"msf1",
			])
	}

	/// Whether files of this format may lack a magic number and therefore
	/// rely on their extension when sniffing (TGA files without a TGA 2.0
	/// footer).
	pub const fn extension_only(self) -> bool {
		matches!(self, Self::Tga | Self::Wbmp)
	}

	/// The format `bytes` start with, by magic number (among the formats this
	/// build decodes).
	pub fn sniff(bytes: &[u8]) -> Option<Self> {
		if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
			Some(Self::Png)
		} else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
			Some(Self::Jpeg)
		} else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
			Some(Self::Gif)
		} else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
			Some(Self::Webp)
		} else if bmp::sniff(bytes) {
			Some(Self::Bmp)
		} else if ico::sniff(bytes) {
			Some(Self::Ico)
		} else if ico::sniff_cur(bytes) {
			Some(Self::Cur)
		} else if icns::sniff(bytes) {
			Some(Self::Icns)
		} else if ani::sniff(bytes) {
			Some(Self::Ani)
		} else if raw::sniff(bytes) {
			Some(Self::Raw)
		} else if tiff::sniff(bytes) {
			Some(Self::Tiff)
		} else if dds::sniff(bytes) {
			Some(Self::Dds)
		} else if ktx::sniff_ktx(bytes) {
			Some(Self::Ktx)
		} else if ktx::sniff_ktx2(bytes) {
			Some(Self::Ktx2)
		} else if basis::sniff(bytes) {
			Some(Self::Basis)
		} else if avif::sniff(bytes) {
			Some(Self::Avif)
		} else if Self::Heif.is_supported() && Self::is_heif(bytes) {
			Some(Self::Heif)
		} else if jp2::sniff(bytes) {
			Some(Self::Jp2)
		} else if jxl::sniff(bytes) {
			Some(Self::Jxl)
		} else if psd::sniff(bytes) {
			Some(Self::Psd)
		} else if hdr::sniff(bytes) {
			Some(Self::Hdr)
		} else if tga::sniff(bytes) {
			Some(Self::Tga)
		} else if sunras::sniff(bytes) {
			Some(Self::SunRas)
		} else if sgi::sniff(bytes) {
			Some(Self::Sgi)
		} else if pcx::sniff(bytes) {
			Some(Self::Pcx)
		} else if xpm::sniff(bytes) {
			Some(Self::Xpm)
		} else if xbm::sniff(bytes) {
			Some(Self::Xbm)
		} else if qoi::sniff(bytes) {
			Some(Self::Qoi)
		} else if farbfeld::sniff(bytes) {
			Some(Self::Farbfeld)
		} else if netpbm::sniff_netpbm(bytes) {
			Some(Self::Netpbm)
		} else if netpbm::sniff_pfm(bytes) {
			Some(Self::Pfm)
		} else if exr::sniff(bytes) {
			Some(Self::Exr)
		} else {
			None
		}
	}

	/// Every file extension (lowercase, without the dot) naming `self`, the
	/// primary extension first.
	pub const fn extensions(self) -> &'static [&'static str] {
		match self {
			Self::Png => &["png", "apng"],
			Self::Jpeg => &["jpg", "jpeg", "jpe", "jfif"],
			Self::Gif => &["gif"],
			Self::Webp => &["webp"],
			Self::Bmp => &["bmp", "dib"],
			Self::Ico => &["ico"],
			Self::Tiff => &["tiff", "tif"],
			Self::Tga => &["tga", "targa"],
			Self::Dds => &["dds"],
			Self::Ktx => &["ktx"],
			Self::Ktx2 => &["ktx2"],
			Self::Basis => &["basis"],
			Self::Avif => &["avif"],
			Self::Psd => &["psd", "psb"],
			Self::Hdr => &["hdr"],
			Self::Heif => &["heic", "heif", "hif"],
			Self::Jp2 => &["jp2", "j2k", "j2c", "jpf", "jpx"],
			Self::Cur => &["cur"],
			Self::Icns => &["icns"],
			Self::Ani => &["ani"],
			Self::Pcx => &["pcx"],
			Self::Sgi => &["sgi", "rgb", "rgba", "bw", "int", "inta"],
			Self::SunRas => &["ras", "sun"],
			Self::Xbm => &["xbm"],
			Self::Xpm => &["xpm"],
			Self::Wbmp => &["wbmp"],
			Self::Netpbm => &["pnm", "pbm", "pgm", "ppm", "pam"],
			Self::Pfm => &["pfm"],
			Self::Qoi => &["qoi"],
			Self::Farbfeld => &["ff"],
			Self::Raw => &["dng", "cr2", "cr3", "nef", "arw", "orf", "rw2", "pef", "srw", "raf"],
			Self::Jxl => &["jxl"],
			Self::Exr => &["exr"],
		}
	}

	/// The primary file extension (without the dot), for saving or exporting.
	pub const fn extension(self) -> &'static str {
		self.extensions()[0]
	}

	/// Every file extension accepted by [`from_extension`](Self::from_extension)
	/// in this build.
	pub fn all_extensions() -> impl Iterator<Item = &'static str> {
		Self::ALL
			.iter()
			.flat_map(|f| f.extensions().iter().copied())
	}

	/// The format a file name extension (without the dot, any case) names
	/// among the formats this build decodes ([`Self::ALL`]): the fallback when
	/// [`sniff`](Self::sniff) finds no magic number, as for TGA files, which
	/// have none unless they carry a TGA 2.0 footer.
	pub fn from_extension(ext: &str) -> Option<Self> {
		Self::ALL
			.iter()
			.copied()
			.find(|f| f.extensions().iter().any(|e| e.eq_ignore_ascii_case(ext)))
	}

	/// The format a media type (any case, optional parameters like `; …`
	/// ignored) names among the formats this build decodes ([`Self::ALL`]).
	pub fn from_mime(mime: &str) -> Option<Self> {
		let essence = mime.split(';').next().unwrap_or(mime).trim();
		let format = if essence.eq_ignore_ascii_case("image/png")
			|| essence.eq_ignore_ascii_case("image/apng")
		{
			Self::Png
		} else if essence.eq_ignore_ascii_case("image/jpeg")
			|| essence.eq_ignore_ascii_case("image/jpg")
			|| essence.eq_ignore_ascii_case("image/pjpeg")
		{
			Self::Jpeg
		} else if essence.eq_ignore_ascii_case("image/gif") {
			Self::Gif
		} else if essence.eq_ignore_ascii_case("image/webp") {
			Self::Webp
		} else if essence.eq_ignore_ascii_case("image/bmp")
			|| essence.eq_ignore_ascii_case("image/x-ms-bmp")
			|| essence.eq_ignore_ascii_case("image/x-bmp")
		{
			Self::Bmp
		} else if essence.eq_ignore_ascii_case("image/x-icon")
			|| essence.eq_ignore_ascii_case("image/vnd.microsoft.icon")
		{
			Self::Ico
		} else if essence.eq_ignore_ascii_case("image/tiff")
			|| essence.eq_ignore_ascii_case("image/tif")
		{
			Self::Tiff
		} else if essence.eq_ignore_ascii_case("image/x-tga")
			|| essence.eq_ignore_ascii_case("image/tga")
			|| essence.eq_ignore_ascii_case("image/x-targa")
		{
			Self::Tga
		} else if essence.eq_ignore_ascii_case("image/vnd-ms.dds")
			|| essence.eq_ignore_ascii_case("image/vnd.ms-dds")
			|| essence.eq_ignore_ascii_case("image/x-dds")
		{
			Self::Dds
		} else if essence.eq_ignore_ascii_case("image/ktx") {
			Self::Ktx
		} else if essence.eq_ignore_ascii_case("image/ktx2") {
			Self::Ktx2
		} else if essence.eq_ignore_ascii_case("image/x-basis") {
			Self::Basis
		} else if essence.eq_ignore_ascii_case("image/avif") {
			Self::Avif
		} else if essence.eq_ignore_ascii_case("image/vnd.adobe.photoshop")
			|| essence.eq_ignore_ascii_case("application/x-photoshop")
			|| essence.eq_ignore_ascii_case("image/x-photoshop")
		{
			Self::Psd
		} else if essence.eq_ignore_ascii_case("image/vnd.radiance")
			|| essence.eq_ignore_ascii_case("image/x-hdr")
		{
			Self::Hdr
		} else if essence.eq_ignore_ascii_case("image/heif")
			|| essence.eq_ignore_ascii_case("image/heic")
			|| essence.eq_ignore_ascii_case("image/heif-sequence")
			|| essence.eq_ignore_ascii_case("image/heic-sequence")
		{
			Self::Heif
		} else if essence.eq_ignore_ascii_case("image/jp2")
			|| essence.eq_ignore_ascii_case("image/jpx")
			|| essence.eq_ignore_ascii_case("image/jpm")
			|| essence.eq_ignore_ascii_case("image/x-jp2")
		{
			Self::Jp2
		} else if essence.eq_ignore_ascii_case("image/x-win-bitmap")
			|| essence.eq_ignore_ascii_case("image/x-cursor")
		{
			Self::Cur
		} else if essence.eq_ignore_ascii_case("image/x-icns")
			|| essence.eq_ignore_ascii_case("image/icns")
		{
			Self::Icns
		} else if essence.eq_ignore_ascii_case("application/x-navi-animation")
			|| essence.eq_ignore_ascii_case("image/x-ani")
		{
			Self::Ani
		} else if essence.eq_ignore_ascii_case("image/vnd.zbrush.pcx")
			|| essence.eq_ignore_ascii_case("image/x-pcx")
			|| essence.eq_ignore_ascii_case("image/pcx")
		{
			Self::Pcx
		} else if essence.eq_ignore_ascii_case("image/x-sgi")
			|| essence.eq_ignore_ascii_case("image/sgi")
			|| essence.eq_ignore_ascii_case("image/x-rgb")
		{
			Self::Sgi
		} else if essence.eq_ignore_ascii_case("image/x-cmu-raster")
			|| essence.eq_ignore_ascii_case("image/x-sun-raster")
		{
			Self::SunRas
		} else if essence.eq_ignore_ascii_case("image/x-xbitmap")
			|| essence.eq_ignore_ascii_case("image/xbm")
		{
			Self::Xbm
		} else if essence.eq_ignore_ascii_case("image/x-xpixmap")
			|| essence.eq_ignore_ascii_case("image/xpm")
		{
			Self::Xpm
		} else if essence.eq_ignore_ascii_case("image/vnd.wap.wbmp")
			|| essence.eq_ignore_ascii_case("image/wbmp")
		{
			Self::Wbmp
		} else if essence.eq_ignore_ascii_case("image/x-portable-anymap")
			|| essence.eq_ignore_ascii_case("image/x-portable-bitmap")
			|| essence.eq_ignore_ascii_case("image/x-portable-graymap")
			|| essence.eq_ignore_ascii_case("image/x-portable-pixmap")
			|| essence.eq_ignore_ascii_case("image/x-portable-arbitrarymap")
		{
			Self::Netpbm
		} else if essence.eq_ignore_ascii_case("image/x-portable-floatmap") {
			Self::Pfm
		} else if essence.eq_ignore_ascii_case("image/qoi")
			|| essence.eq_ignore_ascii_case("image/x-qoi")
		{
			Self::Qoi
		} else if essence.eq_ignore_ascii_case("image/x-farbfeld") {
			Self::Farbfeld
		} else if essence.eq_ignore_ascii_case("image/x-raw")
			|| essence.eq_ignore_ascii_case("image/x-adobe-dng")
			|| essence.eq_ignore_ascii_case("image/x-canon-cr2")
			|| essence.eq_ignore_ascii_case("image/x-canon-cr3")
			|| essence.eq_ignore_ascii_case("image/x-nikon-nef")
			|| essence.eq_ignore_ascii_case("image/x-sony-arw")
			|| essence.eq_ignore_ascii_case("image/x-olympus-orf")
			|| essence.eq_ignore_ascii_case("image/x-panasonic-rw2")
			|| essence.eq_ignore_ascii_case("image/x-pentax-pef")
			|| essence.eq_ignore_ascii_case("image/x-samsung-srw")
			|| essence.eq_ignore_ascii_case("image/x-fuji-raf")
		{
			Self::Raw
		} else if essence.eq_ignore_ascii_case("image/jxl") {
			Self::Jxl
		} else if essence.eq_ignore_ascii_case("image/x-exr")
			|| essence.eq_ignore_ascii_case("image/exr")
		{
			Self::Exr
		} else {
			return None;
		};
		format.is_supported().then_some(format)
	}

	/// The format's media type (`image/png`, …; ICO is `image/x-icon`, the
	/// texture formats their registered or customary names).
	pub const fn mime(self) -> &'static str {
		match self {
			Self::Png => "image/png",
			Self::Jpeg => "image/jpeg",
			Self::Gif => "image/gif",
			Self::Webp => "image/webp",
			Self::Bmp => "image/bmp",
			Self::Ico => "image/x-icon",
			Self::Tiff => "image/tiff",
			Self::Tga => "image/x-tga",
			Self::Dds => "image/vnd-ms.dds",
			Self::Ktx => "image/ktx",
			Self::Ktx2 => "image/ktx2",
			Self::Basis => "image/x-basis",
			Self::Avif => "image/avif",
			Self::Psd => "image/vnd.adobe.photoshop",
			Self::Hdr => "image/vnd.radiance",
			Self::Heif => "image/heif",
			Self::Jp2 => "image/jp2",
			Self::Cur => "image/x-win-bitmap",
			Self::Icns => "image/x-icns",
			Self::Ani => "application/x-navi-animation",
			Self::Pcx => "image/vnd.zbrush.pcx",
			Self::Sgi => "image/x-sgi",
			Self::SunRas => "image/x-cmu-raster",
			Self::Xbm => "image/x-xbitmap",
			Self::Xpm => "image/x-xpixmap",
			Self::Wbmp => "image/vnd.wap.wbmp",
			Self::Netpbm => "image/x-portable-anymap",
			Self::Pfm => "image/x-portable-floatmap",
			Self::Qoi => "image/qoi",
			Self::Farbfeld => "image/x-farbfeld",
			Self::Raw => "image/x-raw",
			Self::Jxl => "image/jxl",
			Self::Exr => "image/x-exr",
		}
	}

	/// The format's display name (`PNG`, `JPEG`, `GIF`, `WebP`, `BMP`, `ICO`,
	/// `TIFF`, `TGA`, `DDS`, `KTX`, `KTX2`, `Basis`, `AVIF`, `PSD`, `HDR`,
	/// `HEIF`).
	pub const fn label(self) -> &'static str {
		match self {
			Self::Png => "PNG",
			Self::Jpeg => "JPEG",
			Self::Gif => "GIF",
			Self::Webp => "WebP",
			Self::Bmp => "BMP",
			Self::Ico => "ICO",
			Self::Tiff => "TIFF",
			Self::Tga => "TGA",
			Self::Dds => "DDS",
			Self::Ktx => "KTX",
			Self::Ktx2 => "KTX2",
			Self::Basis => "Basis",
			Self::Avif => "AVIF",
			Self::Psd => "PSD",
			Self::Hdr => "HDR",
			Self::Heif => "HEIF",
			Self::Jp2 => "JPEG 2000",
			Self::Cur => "CUR",
			Self::Icns => "ICNS",
			Self::Ani => "ANI",
			Self::Pcx => "PCX",
			Self::Sgi => "SGI",
			Self::SunRas => "Sun Raster",
			Self::Xbm => "XBM",
			Self::Xpm => "XPM",
			Self::Wbmp => "WBMP",
			Self::Netpbm => "Netpbm",
			Self::Pfm => "PFM",
			Self::Qoi => "QOI",
			Self::Farbfeld => "Farbfeld",
			Self::Raw => "RAW",
			Self::Jxl => "JPEG XL",
			Self::Exr => "OpenEXR",
		}
	}
}

/// The largest image a decoder accepts, checked against the header before
/// any pixel is allocated.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Limits {
	/// The longest allowed width or height, in px.
	pub side:   u32,
	/// The most pixels (`width × height`) allowed.
	pub pixels: u64,
}

impl Limits {
	/// Standard limits for embedded or untrusted images, such as SVG `<image>`
	/// or CSS `url()`.
	pub const EMBEDDED: Self = Self { side: 4096, pixels: 16_777_216 };
	/// No limit beyond what the decoders can address.
	pub const NONE: Self = Self { side: u32::MAX, pixels: u64::MAX };

	/// Whether a `width × height` image is within these limits.
	pub const fn allow(self, width: u32, height: u32) -> bool {
		width <= self.side && height <= self.side && (width as u64) * (height as u64) <= self.pixels
	}

	/// Reads header dimensions without decoding pixels, returning `None` if
	/// the header cannot be read or the dimensions exceed these limits.
	pub fn probe(self, bytes: &[u8]) -> Option<[u32; 2]> {
		let image = info(bytes).ok()?;
		self
			.allow(image.width, image.height)
			.then_some([image.width, image.height])
	}

	/// Detects the image format and decodes to premultiplied RGBA, returning
	/// `None` on failure or if the image exceeds these limits.
	pub fn decode_premul(self, bytes: &[u8]) -> Option<PremulBitmap> {
		let format = Format::sniff(bytes)?;
		Some(decode(format, bytes, self).ok()?.premultiply())
	}
}

/// Why reading or allocating an image failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
	/// The data is not a valid image of the format (the codec's message), or
	/// uses a feature the codec does not support.
	#[error("{0}")]
	Malformed(String),
	/// The image exceeds the caller's [`Limits`] or the address space.
	#[error("{}", stencil_i18n::tr!("error.image_too_large"))]
	TooLarge,
}

/// An [`Error::Malformed`] with `message`.
pub(crate) fn malformed(message: impl ToString) -> Error {
	Error::Malformed(message.to_string())
}

/// A frame delay as browsers play it: delays of 10 ms or less (ads asking
/// to flash as fast as possible) become 100 ms, as in Chromium and Firefox.
pub(crate) const fn playable_delay(ms: u32) -> u32 {
	if ms <= 10 { 100 } else { ms }
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn crop_clamps_to_the_bitmap() {
		let bitmap =
			Bitmap { width: 3, height: 2, pixels: (0..6u8).map(|i| Rgba8([i, 0, 0, 255])).collect() };
		let crop = bitmap.crop(PixelRect::new(1, 1, 5, 5));
		assert_eq!((crop.width, crop.height), (2, 1));
		assert_eq!(crop.pixels, [Rgba8([4, 0, 0, 255]), Rgba8([5, 0, 0, 255])]);
		assert!(bitmap.crop(PixelRect::new(3, 0, 1, 1)).pixels.is_empty());
	}

	#[test]
	fn premultiply_keeps_the_size_and_scales_color() {
		let bitmap = Bitmap {
			width:  2,
			height: 1,
			pixels: vec![Rgba8([200, 100, 0, 128]), Rgba8([9, 9, 9, 0])],
		};
		let premul = bitmap.premultiply();
		assert_eq!(premul.pixels, [PremulRgba8([100, 50, 0, 128]), PremulRgba8([0, 0, 0, 0])]);
	}

	#[test]
	fn probe_and_decode_premul_enforce_limits() {
		let mut png = Vec::new();
		encode_png(2, 1, &[Rgba8([200, 100, 0, 128]); 2], &mut png).unwrap();

		assert_eq!(Limits::EMBEDDED.probe(&png), Some([2, 1]));
		let bitmap = Limits::EMBEDDED.decode_premul(&png).unwrap();
		assert_eq!((bitmap.width, bitmap.height), (2, 1));
		assert_eq!(bitmap.pixels, [PremulRgba8([100, 50, 0, 128]); 2]);

		for limits in [Limits { side: 1, pixels: 2 }, Limits { side: 2, pixels: 1 }] {
			assert_eq!(limits.probe(&png), None);
			assert!(limits.decode_premul(&png).is_none());
		}
	}

	#[test]
	fn png_at_scale_keeps_the_point_size_and_exact_pixels() {
		let pixels = [Rgba8([41, 90, 135, 47]), Rgba8([7, 0, 199, 255])];
		for scale in [1.0, 2.0, 3.0] {
			let mut bytes = Vec::new();
			encode_png_at_scale(2, 1, &pixels, scale, &mut bytes).unwrap();
			let header = info(&bytes).unwrap();
			assert_eq!((header.width, header.height), (2, 1));
			assert!((f64::from(header.density.unwrap()) - scale * 72.0).abs() <= 0.013);
			assert_eq!(decode(Format::Png, &bytes, Limits::NONE).unwrap().pixels, pixels);
		}
	}

	#[test]
	fn extensions_name_formats_in_any_case() {
		let cases = [
			("png", Format::Png),
			("APNG", Format::Png),
			("JPG", Format::Jpeg),
			("jpeg", Format::Jpeg),
			("jpe", Format::Jpeg),
			("JFIF", Format::Jpeg),
			("bmp", Format::Bmp),
			("dib", Format::Bmp),
			("tif", Format::Tiff),
			("tiff", Format::Tiff),
			("TGA", Format::Tga),
			("targa", Format::Tga),
			("Dds", Format::Dds),
			("ktx", Format::Ktx),
			("KTX2", Format::Ktx2),
			("basis", Format::Basis),
			("avif", Format::Avif),
			("psd", Format::Psd),
			("psb", Format::Psd),
			("hdr", Format::Hdr),
			("jp2", Format::Jp2),
			("J2K", Format::Jp2),
			("j2c", Format::Jp2),
			("jpf", Format::Jp2),
			("jpx", Format::Jp2),
			("cur", Format::Cur),
			("ICNS", Format::Icns),
			("ani", Format::Ani),
			("pcx", Format::Pcx),
			("sgi", Format::Sgi),
			("rgb", Format::Sgi),
			("rgba", Format::Sgi),
			("bw", Format::Sgi),
			("int", Format::Sgi),
			("inta", Format::Sgi),
			("ras", Format::SunRas),
			("sun", Format::SunRas),
			("xbm", Format::Xbm),
			("xpm", Format::Xpm),
			("wbmp", Format::Wbmp),
			("pnm", Format::Netpbm),
			("PBM", Format::Netpbm),
			("pgm", Format::Netpbm),
			("ppm", Format::Netpbm),
			("pam", Format::Netpbm),
			("PFM", Format::Pfm),
			("qoi", Format::Qoi),
			("FF", Format::Farbfeld),
			("EXR", Format::Exr),
		];
		for (ext, format) in cases {
			assert_eq!(Format::from_extension(ext), Some(format), "{ext}");
		}
		for ext in ["", ".png", "pngx", "jp"] {
			assert_eq!(Format::from_extension(ext), None, "{ext}");
		}
		let expected_heif = cfg!(target_vendor = "apple").then_some(Format::Heif);
		for ext in ["heic", "HEIF", "hif"] {
			assert_eq!(Format::from_extension(ext), expected_heif, "{ext}");
		}
	}

	#[test]
	fn format_table_round_trips_extensions_and_mimes() {
		let all_exts: Vec<&str> = Format::all_extensions().collect();
		for &format in Format::ALL {
			assert!(format.is_supported(), "{format:?}");
			assert_eq!(format.extensions()[0], format.extension(), "{format:?}");
			assert_eq!(Format::from_mime(format.mime()), Some(format), "{format:?}");
			for &ext in format.extensions() {
				assert_eq!(Format::from_extension(ext), Some(format), "{ext}");
				assert!(all_exts.contains(&ext), "{ext}");
			}
		}
		assert_eq!(Format::from_mime("IMAGE/JPEG; charset=binary"), Some(Format::Jpeg));
		assert_eq!(Format::from_mime("image/apng"), Some(Format::Png));
		assert_eq!(Format::from_mime("image/vnd.microsoft.icon"), Some(Format::Ico));
		assert_eq!(Format::from_mime("image/svg+xml"), None);
		assert!(Format::Tga.extension_only());
		assert!(!Format::Png.extension_only());
		assert!(Format::is_heif(b"\0\0\0\x18ftypheic"));
		assert!(!Format::is_heif(b"\0\0\0\x18ftypavif\0\0\0\0mif1"));
		assert!(!Format::is_heif(b"\0\0\0\x18ftypmp42"));
	}

	#[test]
	fn texture_formats_sniff_by_magic() {
		let ktx = |version: &[u8; 2]| {
			[&[0xab, b'K', b'T', b'X', b' '][..], version, &[0xbb, b'\r', b'\n', 0x1a, b'\n']].concat()
		};
		assert_eq!(Format::sniff(&ktx(b"11")), Some(Format::Ktx));
		assert_eq!(Format::sniff(&ktx(b"20")), Some(Format::Ktx2));
		assert_eq!(Format::sniff(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n"), Some(Format::Hdr));
		assert_eq!(
			Format::sniff(b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x01\0\0\0\x01\0\x08\0\x03"),
			Some(Format::Psd)
		);
		assert_eq!(Format::sniff(b"DDS \x7c\0\0\0"), Some(Format::Dds));
		assert_eq!(Format::sniff(b"DDS is a texture format\n"), None);
		assert_eq!(Format::sniff(b"\0\0\x02\0\0\0\0\0\0\0\0\0\x01\0\x01\0\x18\0"), None);
	}
}
