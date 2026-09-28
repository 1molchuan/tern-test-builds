//! The non-text sides of a change.
//!
//! Images decoded for preview, Git LFS pointers resolved from the local object
//! store, binaries and files too large to diff, each as an explicit [`Side`]
//! the diff surface can show.
//!
//! [`load`] runs on the worker for a [`DiffRequest`] whose diff is binary,
//! names an image or carries an LFS pointer; [`sizes_exceed`] is the guard
//! that keeps oversized files out of `git diff` altogether.

use std::{
	fs,
	io::Cursor,
	path::{Path, PathBuf},
};

use crate::git::{
	GitError, Repo,
	diff::{EMPTY_TREE, first_parent},
	model::{DiffRequest, Scope},
};

/// Files larger than this show a placeholder instead of a diff.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// The largest canonical Git LFS pointer.
const LFS_POINTER_MAX_BYTES: usize = 1024;
/// The first line of every LFS pointer.
const LFS_VERSION: &str = "version https://git-lfs.github.com/spec/v1";
/// Decoded images larger than this many pixels are refused.
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;
/// Longest side of a preview (larger images are box-downsampled, SVGs
/// rasterized to fit).
pub const PREVIEW_MAX_PX: u32 = 2048;
/// Leading bytes scanned for a NUL (binary) or an `<svg` tag.
const SNIFF_BYTES: usize = 8000;

/// A parsed Git LFS pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LfsPointer {
	/// The object's SHA-256, 64 lowercase hex digits.
	pub oid:  String,
	/// The object's size in bytes.
	pub size: u64,
}

/// The image formats previews decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageKind {
	/// PNG.
	Png,
	/// JPEG.
	Jpeg,
	/// GIF (first frame).
	Gif,
	/// WebP (lossy or lossless, still).
	Webp,
	/// SVG / SVGZ, rasterized.
	Svg,
}

impl ImageKind {
	/// The format's display name (`PNG`, …).
	pub const fn label(self) -> &'static str {
		match self {
			Self::Png => "PNG",
			Self::Jpeg => "JPEG",
			Self::Gif => "GIF",
			Self::Webp => "WebP",
			Self::Svg => "SVG",
		}
	}
}

/// A decoded preview: premultiplied sRGB RGBA8, at most
/// [`PREVIEW_MAX_PX`] on a side.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
	/// Source format.
	pub kind:   ImageKind,
	/// Source width in px (before any preview downsampling).
	pub width:  u32,
	/// Source height in px.
	pub height: u32,
	/// Preview width in px.
	pub pw:     u32,
	/// Preview height in px.
	pub ph:     u32,
	/// Preview pixels, `pw × ph × 4` bytes.
	pub rgba:   Vec<u8>,
}

impl std::fmt::Debug for Picture {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Picture")
			.field("kind", &self.kind)
			.field("width", &self.width)
			.field("height", &self.height)
			.finish_non_exhaustive()
	}
}

/// One side of a change that is not plain diffable text (or is, beside a
/// side that is not).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Side {
	/// The file does not exist on this side.
	Empty,
	/// Diffable text of `size` bytes (an LFS object when `lfs` is set).
	Text {
		/// Bytes.
		size: u64,
		/// The LFS object id it was resolved from.
		lfs:  Option<String>,
	},
	/// A decoded image.
	Image {
		/// The preview.
		picture: Box<Picture>,
		/// Bytes of the encoded file.
		size:    u64,
		/// The LFS object id it was resolved from.
		lfs:     Option<String>,
	},
	/// Binary content with no preview.
	Binary {
		/// Bytes.
		size: u64,
		/// The LFS object id it was resolved from.
		lfs:  Option<String>,
	},
	/// Larger than [`MAX_FILE_BYTES`]: not read.
	TooLarge {
		/// Bytes.
		size: u64,
		/// The LFS object id (for a too-large LFS object).
		lfs:  Option<String>,
	},
	/// An LFS pointer whose object is not in the local store (not fetched,
	/// or its size does not match).
	LfsMissing {
		/// The object id.
		oid:  String,
		/// The size the pointer records.
		size: u64,
	},
}

impl Side {
	/// Whether this side can take part in a text diff.
	pub const fn is_text(&self) -> bool {
		matches!(self, Self::Empty | Self::Text { .. })
	}

	/// The LFS object id behind this side, if any.
	pub fn lfs_oid(&self) -> Option<&str> {
		match self {
			Self::Text { lfs, .. }
			| Self::Image { lfs, .. }
			| Self::Binary { lfs, .. }
			| Self::TooLarge { lfs, .. } => lfs.as_deref(),
			Self::LfsMissing { oid, .. } => Some(oid),
			Self::Empty => None,
		}
	}
}

/// Both sides of a media or binary change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assets {
	/// The old side.
	pub old: Side,
	/// The new side.
	pub new: Side,
}

impl Assets {
	/// Whether both sides are text (nothing to preview).
	pub const fn is_text(&self) -> bool {
		self.old.is_text() && self.new.is_text()
	}

	/// Whether either side is an image.
	pub const fn has_image(&self) -> bool {
		matches!(self.old, Side::Image { .. }) || matches!(self.new, Side::Image { .. })
	}
}

/// Where one side's bytes come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
	/// The side does not exist.
	None,
	/// A blob spec for `git cat-file` (`:0:path`, `HEAD:path`, `<id>:path`).
	Blob(String),
	/// A worktree path.
	Worktree(String),
}

/// The old and new sources of `req`'s sides.
pub fn sources(repo: &Repo, req: &DiffRequest) -> Result<(Source, Source), GitError> {
	let old_path = req.old_path.as_deref().unwrap_or(&req.path);
	let tree = |base: &str| {
		if base == EMPTY_TREE {
			Source::None
		} else {
			Source::Blob(format!("{base}:{old_path}"))
		}
	};
	Ok(match &req.scope {
		Scope::Commit(id) => {
			let base = first_parent(repo, id)?.unwrap_or_else(|| EMPTY_TREE.to_owned());
			(tree(&base), Source::Blob(format!("{id}:{}", req.path)))
		},
		Scope::Range { oldest, newest } => {
			let base = first_parent(repo, oldest)?.unwrap_or_else(|| EMPTY_TREE.to_owned());
			(tree(&base), Source::Blob(format!("{newest}:{}", req.path)))
		},
		Scope::Staged => {
			(Source::Blob(format!("HEAD:{old_path}")), Source::Blob(format!(":0:{}", req.path)))
		},
		Scope::Unstaged => {
			(Source::Blob(format!(":0:{}", req.path)), Source::Worktree(req.path.clone()))
		},
	})
}

/// The size of a source (`None` when it does not exist).
fn size_of(repo: &Repo, source: &Source) -> Option<u64> {
	match source {
		Source::None => None,
		Source::Worktree(path) => fs::metadata(repo.abs(path)).ok().map(|m| m.len()),
		Source::Blob(spec) => repo
			.git(&["cat-file", "-s", spec])
			.ok()?
			.trim()
			.parse()
			.ok(),
	}
}

/// The bytes of a source (`None` when it does not exist).
fn bytes_of(repo: &Repo, source: &Source) -> Option<Vec<u8>> {
	match source {
		Source::None => None,
		Source::Worktree(path) => fs::read(repo.abs(path)).ok(),
		Source::Blob(spec) => repo.git_bytes(&["cat-file", "blob", spec], None).ok(),
	}
}

/// The size guard: both sides' placeholders when either exceeds
/// [`MAX_FILE_BYTES`] (the other side is sized only), else `None`.
pub fn sizes_exceed(repo: &Repo, req: &DiffRequest) -> Result<Option<Assets>, GitError> {
	let (old, new) = sources(repo, req)?;
	let (old_size, new_size) = (size_of(repo, &old), size_of(repo, &new));
	if old_size.max(new_size).unwrap_or(0) <= MAX_FILE_BYTES {
		return Ok(None);
	}
	let side = |size: Option<u64>| match size {
		None => Side::Empty,
		Some(size) if size > MAX_FILE_BYTES => Side::TooLarge { size, lfs: None },
		Some(size) => Side::Binary { size, lfs: None },
	};
	Ok(Some(Assets { old: side(old_size), new: side(new_size) }))
}

/// Both sides of `req` classified (LFS pointers resolved, images decoded),
/// or `None` when both are diffable text.
pub fn load(repo: &Repo, req: &DiffRequest) -> Result<Option<Assets>, GitError> {
	let (old, new) = sources(repo, req)?;
	let store = lfs_store(repo);
	let side = |source: &Source| {
		size_of(repo, source).map_or(Side::Empty, |size| {
			if size > MAX_FILE_BYTES {
				return Side::TooLarge { size, lfs: None };
			}
			bytes_of(repo, source)
				.map_or(Side::Empty, |bytes| classify(&bytes, &req.path, store.as_deref()))
		})
	};
	let assets = Assets { old: side(&old), new: side(&new) };
	Ok((!assets.is_text()).then_some(assets))
}

/// The local LFS object directory: `lfs.storage` (relative to the common
/// git dir) or `<common-dir>/lfs`, plus `objects`.
fn lfs_store(repo: &Repo) -> Option<PathBuf> {
	let common = repo
		.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
		.ok()?;
	let common = PathBuf::from(common.trim());
	let storage = repo
		.git(&["config", "--get", "lfs.storage"])
		.ok()
		.map(|s| s.trim().to_owned())
		.filter(|s| !s.is_empty());
	let root = storage.map_or_else(|| common.join("lfs"), |s| common.join(s));
	Some(root.join("objects"))
}

/// Where `oid` lives under an LFS object directory: `ab/cd/abcd…`.
pub fn lfs_object_path(store: &Path, oid: &str) -> PathBuf {
	store.join(&oid[..2]).join(&oid[2..4]).join(oid)
}

/// Classifies one side's bytes.
///
/// An LFS pointer is resolved from `store` (missing or mis-sized objects
/// become [`Side::LfsMissing`], oversized ones [`Side::TooLarge`]), then
/// images decode, other NUL-bearing content is binary and the rest is text.
pub fn classify(bytes: &[u8], path: &str, store: Option<&Path>) -> Side {
	let Some(pointer) = parse_lfs_pointer(bytes) else {
		return content(bytes, path, None);
	};
	if pointer.size > MAX_FILE_BYTES {
		return Side::TooLarge { size: pointer.size, lfs: Some(pointer.oid) };
	}
	let object = store.and_then(|store| fs::read(lfs_object_path(store, &pointer.oid)).ok());
	match object {
		Some(object) if object.len() as u64 == pointer.size => {
			content(&object, path, Some(pointer.oid))
		},
		_ => Side::LfsMissing { oid: pointer.oid, size: pointer.size },
	}
}

/// Classifies resolved content (see [`classify`]).
fn content(bytes: &[u8], path: &str, lfs: Option<String>) -> Side {
	let size = bytes.len() as u64;
	if let Some(kind) = image_kind(bytes, path)
		&& let Some(picture) = decode(kind, bytes)
	{
		return Side::Image { picture: Box::new(picture), size, lfs };
	}
	if bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) {
		Side::Binary { size, lfs }
	} else {
		Side::Text { size, lfs }
	}
}

/// Parses a canonical Git LFS pointer (at most 1 KiB, the spec's version
/// line first, a `sha256` oid and a size).
pub fn parse_lfs_pointer(bytes: &[u8]) -> Option<LfsPointer> {
	if bytes.len() > LFS_POINTER_MAX_BYTES {
		return None;
	}
	let text = std::str::from_utf8(bytes).ok()?;
	let mut lines = text.lines();
	if lines.next()? != LFS_VERSION {
		return None;
	}
	let (mut oid, mut size) = (None, None);
	for line in lines {
		if let Some(hex) = line.strip_prefix("oid sha256:") {
			if hex.len() == 64
				&& hex
					.bytes()
					.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
			{
				oid = Some(hex.to_owned());
			}
		} else if let Some(n) = line.strip_prefix("size ")
			&& !n.is_empty()
			&& n.bytes().all(|b| b.is_ascii_digit())
		{
			size = n.parse().ok();
		}
	}
	Some(LfsPointer { oid: oid?, size: size? })
}

/// Whether `path`'s extension names an image format previews decode.
pub fn path_is_image(path: &str) -> bool {
	kind_by_extension(path).is_some()
}

/// The image kind of `path`'s extension.
fn kind_by_extension(path: &str) -> Option<ImageKind> {
	let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
	Some(match ext.as_str() {
		"png" => ImageKind::Png,
		"jpg" | "jpeg" => ImageKind::Jpeg,
		"gif" => ImageKind::Gif,
		"webp" => ImageKind::Webp,
		"svg" | "svgz" => ImageKind::Svg,
		_ => return None,
	})
}

/// The image kind of `bytes`: magic numbers first, then an `<svg` tag in
/// text content, then `path`'s extension for SVGs.
pub fn image_kind(bytes: &[u8], path: &str) -> Option<ImageKind> {
	if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
		return Some(ImageKind::Png);
	}
	if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
		return Some(ImageKind::Jpeg);
	}
	if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
		return Some(ImageKind::Gif);
	}
	if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
		return Some(ImageKind::Webp);
	}
	if kind_by_extension(path) == Some(ImageKind::Svg) {
		return Some(ImageKind::Svg);
	}
	let head = &bytes[..bytes.len().min(SNIFF_BYTES)];
	if head.contains(&0) {
		return None;
	}
	let text = String::from_utf8_lossy(head).to_ascii_lowercase();
	text
		.match_indices("<svg")
		.any(|(at, _)| {
			matches!(text.as_bytes().get(at + 4), Some(b' ' | b'\n' | b'\r' | b'\t' | b'>'))
		})
		.then_some(ImageKind::Svg)
}

/// Decodes `bytes` as `kind` into a preview; `None` when it is malformed or
/// larger than the pixel guard.
pub fn decode(kind: ImageKind, bytes: &[u8]) -> Option<Picture> {
	let (width, height, rgba) = match kind {
		ImageKind::Png => decode_png(bytes)?,
		ImageKind::Jpeg => decode_jpeg(bytes)?,
		ImageKind::Gif => decode_gif(bytes)?,
		ImageKind::Webp => decode_webp(bytes)?,
		ImageKind::Svg => return rasterize_svg(bytes),
	};
	if width == 0 || height == 0 || rgba.len() != width * height * 4 {
		return None;
	}
	let premul: Vec<u8> = rgba
		.as_chunks::<4>()
		.0
		.iter()
		.flat_map(|&p| premultiply(p))
		.collect();
	let (pw, ph, pixels) = downsample(width, height, premul);
	Some(Picture {
		kind,
		width: u32::try_from(width).ok()?,
		height: u32::try_from(height).ok()?,
		pw: u32::try_from(pw).ok()?,
		ph: u32::try_from(ph).ok()?,
		rgba: pixels,
	})
}

/// Whether `width × height` passes the pixel guard.
const fn within_guard(width: usize, height: usize) -> bool {
	(width as u64).saturating_mul(height as u64) <= MAX_IMAGE_PIXELS
}

/// PNG → `(width, height, straight RGBA8)`.
pub fn decode_png(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
	let mut decoder = png::Decoder::new(Cursor::new(bytes));
	decoder.set_transformations(png::Transformations::normalize_to_color8());
	let mut reader = decoder.read_info().ok()?;
	let (w, h) = reader.info().size();
	if !within_guard(w as usize, h as usize) {
		return None;
	}
	let mut buffer = vec![0; reader.output_buffer_size()?];
	let info = reader.next_frame(&mut buffer).ok()?;
	let (width, height) = (info.width as usize, info.height as usize);
	let pixels = &buffer[..info.buffer_size()];
	let rgba = match info.color_type {
		png::ColorType::Rgba => pixels.to_vec(),
		png::ColorType::Rgb => pixels
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[r, g, b]| [r, g, b, 255])
			.collect(),
		png::ColorType::GrayscaleAlpha => pixels
			.as_chunks::<2>()
			.0
			.iter()
			.flat_map(|&[l, a]| [l, l, l, a])
			.collect(),
		png::ColorType::Grayscale => pixels.iter().flat_map(|&g| [g, g, g, 255]).collect(),
		png::ColorType::Indexed => return None,
	};
	Some((width, height, rgba))
}

/// JPEG → `(width, height, straight RGBA8)`.
///
/// The decoder emits the file's own color space and this module converts
/// it: zune-jpeg's NEON color conversion would be instantiated here, and
/// the dev profile's Cranelift backend aborts on its intrinsics.
pub fn decode_jpeg(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
	use zune_jpeg::{
		JpegDecoder,
		zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
	};
	let mut decoder = JpegDecoder::new(ZCursor::new(bytes));
	decoder.decode_headers().ok()?;
	let (w, h) = decoder.dimensions()?;
	if !within_guard(w, h) {
		return None;
	}
	let space = decoder.input_colorspace()?;
	if !matches!(
		space,
		ColorSpace::YCbCr | ColorSpace::Luma | ColorSpace::RGB | ColorSpace::CMYK | ColorSpace::YCCK
	) {
		return None;
	}
	decoder.set_options(DecoderOptions::default().jpeg_set_out_colorspace(space));
	let samples = decoder.decode().ok()?;
	let info = decoder.info()?;
	let rgba = match space {
		ColorSpace::Luma => samples.iter().flat_map(|&l| [l, l, l, 255]).collect(),
		ColorSpace::RGB => samples
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[r, g, b]| [r, g, b, 255])
			.collect(),
		ColorSpace::YCbCr => samples
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[y, cb, cr]| ycbcr_to_rgba(y, cb, cr))
			.collect(),
		ColorSpace::CMYK => samples
			.as_chunks::<4>()
			.0
			.iter()
			.flat_map(|&[c, m, y, k]| [scale(c, k), scale(m, k), scale(y, k), 255])
			.collect(),
		_ => samples
			.as_chunks::<4>()
			.0
			.iter()
			.flat_map(|&[y, cb, cr, k]| {
				let [r, g, b, _] = ycbcr_to_rgba(y, cb, cr);
				[scale(255 - r, k), scale(255 - g, k), scale(255 - b, k), 255]
			})
			.collect(),
	};
	Some((usize::from(info.width), usize::from(info.height), rgba))
}

/// GIF → the first frame composed on its logical screen, straight RGBA8.
fn decode_gif(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
	let mut options = gif::DecodeOptions::new();
	options.set_color_output(gif::ColorOutput::RGBA);
	let mut decoder = options.read_info(Cursor::new(bytes)).ok()?;
	let (width, height) = (usize::from(decoder.width()), usize::from(decoder.height()));
	if !within_guard(width, height) {
		return None;
	}
	let frame = decoder.read_next_frame().ok()??;
	let mut canvas = vec![0u8; width * height * 4];
	let (left, top) = (usize::from(frame.left), usize::from(frame.top));
	let fw = usize::from(frame.width);
	for (y, row) in frame.buffer.chunks_exact(fw * 4).enumerate() {
		let cy = top + y;
		if cy >= height {
			break;
		}
		let take = fw.min(width.saturating_sub(left));
		let at = (cy * width + left) * 4;
		canvas[at..at + take * 4].copy_from_slice(&row[..take * 4]);
	}
	Some((width, height, canvas))
}

/// WebP → straight RGBA8.
fn decode_webp(bytes: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
	let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
	let (w, h) = decoder.dimensions();
	let (width, height) = (w as usize, h as usize);
	if !within_guard(width, height) {
		return None;
	}
	let mut buffer = vec![0; decoder.output_buffer_size()?];
	decoder.read_image(&mut buffer).ok()?;
	let rgba = if decoder.has_alpha() {
		buffer
	} else {
		buffer
			.as_chunks::<3>()
			.0
			.iter()
			.flat_map(|&[r, g, b]| [r, g, b, 255])
			.collect()
	};
	Some((width, height, rgba))
}

/// Rasterizes an SVG (or SVGZ) to fit [`PREVIEW_MAX_PX`], keeping its
/// intrinsic size when smaller.
fn rasterize_svg(bytes: &[u8]) -> Option<Picture> {
	let tree = usvg::Tree::from_data(bytes, &usvg::Options::default()).ok()?;
	let size = tree.size();
	let (w, h) = (size.width(), size.height());
	if !(w > 0.0 && h > 0.0) {
		return None;
	}
	#[expect(clippy::cast_precision_loss, reason = "a small pixel bound")]
	let fit = (PREVIEW_MAX_PX as f32 / w.max(h)).min(1.0);
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "positive and at most PREVIEW_MAX_PX"
	)]
	let (pw, ph) = (((w * fit).ceil() as u32).max(1), ((h * fit).ceil() as u32).max(1));
	let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph)?;
	resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(fit, fit), &mut pixmap.as_mut());
	#[expect(
		clippy::cast_possible_truncation,
		clippy::cast_sign_loss,
		reason = "SVG sizes are positive and finite"
	)]
	let (width, height) = (w.ceil() as u32, h.ceil() as u32);
	Some(Picture { kind: ImageKind::Svg, width, height, pw, ph, rgba: pixmap.take() })
}

/// Box-downsamples premultiplied pixels by the smallest integer factor that
/// fits [`PREVIEW_MAX_PX`].
fn downsample(width: usize, height: usize, pixels: Vec<u8>) -> (usize, usize, Vec<u8>) {
	let max = PREVIEW_MAX_PX as usize;
	let factor = width.max(height).div_ceil(max);
	if factor <= 1 {
		return (width, height, pixels);
	}
	let (pw, ph) = (width.div_ceil(factor), height.div_ceil(factor));
	let mut out = vec![0u8; pw * ph * 4];
	for py in 0..ph {
		for px in 0..pw {
			let mut sum = [0u32; 4];
			let mut n = 0u32;
			for y in py * factor..((py + 1) * factor).min(height) {
				for x in px * factor..((px + 1) * factor).min(width) {
					let at = (y * width + x) * 4;
					for (s, &v) in sum.iter_mut().zip(&pixels[at..at + 4]) {
						*s += u32::from(v);
					}
					n += 1;
				}
			}
			let at = (py * pw + px) * 4;
			for (o, s) in out[at..at + 4].iter_mut().zip(sum) {
				*o = u8::try_from(s / n.max(1)).unwrap_or(u8::MAX);
			}
		}
	}
	(pw, ph, out)
}

/// JFIF (full-range BT.601) YCbCr → opaque RGBA.
fn ycbcr_to_rgba(y: u8, cb: u8, cr: u8) -> [u8; 4] {
	let (y, cb, cr) = (f32::from(y), f32::from(cb) - 128.0, f32::from(cr) - 128.0);
	[
		to_u8(1.402f32.mul_add(cr, y)),
		to_u8(0.714_136f32.mul_add(-cr, 0.344_136f32.mul_add(-cb, y))),
		to_u8(1.772f32.mul_add(cb, y)),
		255,
	]
}

/// A channel value rounded and clamped to `0..=255`.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0..=255")]
const fn to_u8(value: f32) -> u8 {
	value.round().clamp(0.0, 255.0) as u8
}

/// `value * factor / 255`, rounded (Adobe CMYK/YCCK ink scaling).
#[expect(clippy::cast_possible_truncation, reason = "the quotient is at most 255")]
const fn scale(value: u8, factor: u8) -> u8 {
	((value as u16 * factor as u16 + 127) / 255) as u8
}

/// Straight RGBA → premultiplied (rounded).
pub const fn premultiply([r, g, b, a]: [u8; 4]) -> [u8; 4] {
	[scale(r, a), scale(g, a), scale(b, a), a]
}

#[cfg(test)]
mod tests {
	use super::*;

	const OID: &str = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";

	fn pointer(size: u64) -> String {
		format!("{LFS_VERSION}\noid sha256:{OID}\nsize {size}\n")
	}

	#[test]
	fn lfs_pointer_parses_only_canonical_pointers() {
		assert_eq!(
			parse_lfs_pointer(pointer(12345).as_bytes()),
			Some(LfsPointer { oid: OID.to_owned(), size: 12345 })
		);
		// CRLF pointers and extra keys still parse.
		let crlf = format!("{LFS_VERSION}\r\next-0-foo sha256:x\r\noid sha256:{OID}\r\nsize 7\r\n");
		assert_eq!(parse_lfs_pointer(crlf.as_bytes()).map(|p| p.size), Some(7));
		// Wrong version line, uppercase or short oid, missing size, oversized.
		assert_eq!(parse_lfs_pointer(b"version 2\noid sha256:aa\nsize 1\n"), None);
		let upper = pointer(1).replace(OID, &OID.to_uppercase());
		assert_eq!(parse_lfs_pointer(upper.as_bytes()), None);
		assert_eq!(parse_lfs_pointer(format!("{LFS_VERSION}\noid sha256:{OID}\n").as_bytes()), None);
		let mut big = pointer(1).into_bytes();
		big.resize(LFS_POINTER_MAX_BYTES + 1, b'\n');
		assert_eq!(parse_lfs_pointer(&big), None);
	}

	#[test]
	fn lfs_pointers_resolve_from_the_store_or_report_why_not() {
		let store = std::env::temp_dir().join(format!("kraken-lfs-{}", std::process::id()));
		let object = lfs_object_path(&store, OID);
		assert!(object.ends_with(format!("4d/7a/{OID}")));
		fs::create_dir_all(object.parent().unwrap()).unwrap();
		fs::write(&object, b"hello lfs\n").unwrap();

		// Present with the recorded size: the object's content is classified.
		assert_eq!(classify(pointer(10).as_bytes(), "a.txt", Some(&store)), Side::Text {
			size: 10,
			lfs:  Some(OID.to_owned()),
		});
		// Size mismatch or no store: missing.
		let missing = Side::LfsMissing { oid: OID.to_owned(), size: 11 };
		assert_eq!(classify(pointer(11).as_bytes(), "a.txt", Some(&store)), missing);
		assert_eq!(classify(pointer(11).as_bytes(), "a.txt", None), missing);
		// Larger than the guard: never read.
		let huge = MAX_FILE_BYTES + 1;
		assert_eq!(classify(pointer(huge).as_bytes(), "a.bin", Some(&store)), Side::TooLarge {
			size: huge,
			lfs:  Some(OID.to_owned()),
		});
		fs::remove_dir_all(&store).unwrap();
	}

	#[test]
	fn content_is_image_binary_or_text() {
		let mut png = Vec::new();
		{
			let mut encoder = png::Encoder::new(&mut png, 2, 1);
			encoder.set_color(png::ColorType::Rgba);
			encoder.set_depth(png::BitDepth::Eight);
			let mut writer = encoder.write_header().unwrap();
			writer
				.write_image_data(&[255, 0, 0, 255, 0, 0, 255, 128])
				.unwrap();
		}
		let Side::Image { picture, size, lfs: None } = classify(&png, "x.dat", None) else {
			panic!("png decodes by magic regardless of extension");
		};
		assert_eq!(
			(picture.kind, picture.width, picture.height, size),
			(ImageKind::Png, 2, 1, png.len() as u64)
		);
		// Premultiplied: half-transparent blue.
		assert_eq!(&picture.rgba[4..], &[0, 0, 128, 128]);

		let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2"><rect width="4" height="2" fill="red"/></svg>"#;
		let Side::Image { picture, .. } = classify(svg, "icon.txt", None) else {
			panic!("svg sniffed from its tag");
		};
		assert_eq!((picture.kind, picture.pw, picture.ph), (ImageKind::Svg, 4, 2));

		assert_eq!(classify(b"a\0b", "x.bin", None), Side::Binary { size: 3, lfs: None });
		assert_eq!(classify(b"plain", "x.txt", None), Side::Text { size: 5, lfs: None });
		// A broken image falls back to binary/text classification.
		assert_eq!(classify(b"\x89PNG\r\n\x1a\n\0junk", "x.png", None), Side::Binary {
			size: 13,
			lfs:  None,
		});
	}

	#[test]
	fn large_images_downsample_to_the_preview_bound() {
		let (w, h, px) = downsample(4100, 10, vec![255; 4100 * 10 * 4]);
		assert_eq!((w, h), (1367, 4));
		assert_eq!(px.len(), w * h * 4);
		assert!(px.iter().all(|&v| v == 255));
	}
}
