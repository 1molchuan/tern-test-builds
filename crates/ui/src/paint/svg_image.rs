//! URL images cached by source: SVG drawing operations stay vector, while
//! raster formats upload once. `data:`, `file://` and local paths are supported.

use std::sync::Arc;

use rustc_hash::FxHashMap;

use crate::gfx;

/// Builds without use after which a cached image is released.
const MAX_AGE: u64 = 600;

/// Largest image side and pixel count decoded for a `url()`.
const LIMITS: stencil_image::Limits = stencil_image::Limits { side: 4096, pixels: 16_777_216 };

/// The URL a host leaves in place of one it refused to resolve (CSS's
/// invalid URL): loads nothing, and the host already said why.
const INVALID_URL: &str = "about:invalid";

/// A URL's retained drawing or leased raster upload.
#[derive(Clone)]
pub(crate) enum UrlImage {
	/// Scale-independent drawing operations.
	Vector(Arc<gfx::Svg>),
	/// Uploaded pixels and intrinsic dimensions.
	Raster { image: gfx::ImageLease, size: [f32; 2] },
}

impl UrlImage {
	/// Intrinsic dimensions in CSS pixels.
	pub fn size(&self) -> [f32; 2] {
		match self {
			Self::Vector(svg) => svg.size(),
			Self::Raster { size, .. } => *size,
		}
	}

	/// Draws the source into `rect`, retaining any sampled upload.
	pub fn draw(&self, scene: &mut gfx::Scene, rect: gfx::Rect, sampling: gfx::Sampling) {
		match self {
			Self::Vector(svg) => svg.draw(scene, rect, None),
			Self::Raster { image, .. } => {
				scene.retain_image(image);
				scene.image(rect, gfx::Radii::ZERO, image.id(), 1.0, sampling);
			},
		}
	}
}

/// A decoded URL, including failures so unreadable sources warn only once.
struct Entry {
	image: Option<UrlImage>,
	used:  u64,
}

/// Source cache independent of device scale or destination dimensions.
#[derive(Default)]
pub struct UrlCache {
	entries: FxHashMap<String, Entry>,
}

impl UrlCache {
	/// Loads a URL on first use, parsing vectors or uploading raster pixels.
	pub fn get(
		&mut self,
		url: &str,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		frame: u64,
	) -> Option<UrlImage> {
		if let Some(entry) = self.entries.get_mut(url) {
			entry.used = frame;
			return entry.image.clone();
		}
		let source = load_url(url);
		if source.is_none() && url.trim() != INVALID_URL {
			tracing::warn!(
				url = url.get(..120).unwrap_or(url),
				"cannot load CSS image url(); supported are data:, file:// and local paths to SVG and \
				 raster image files"
			);
		}
		let image = source.map(|source| match source {
			Source::Vector(svg) => UrlImage::Vector(svg),
			Source::Raster(data, size) => {
				let image = renderer.upload_image(gpu, &data);
				UrlImage::Raster { image: renderer.retire_image_on_drop(image), size }
			},
		});
		self
			.entries
			.insert(url.to_owned(), Entry { image: image.clone(), used: frame });
		image
	}

	/// Releases unused sources; scenes retain uploads they still sample.
	pub fn evict(&mut self, frame: u64) {
		self
			.entries
			.retain(|_, entry| entry.used + MAX_AGE >= frame);
	}
}

/// A decoded source before a raster's first GPU upload.
enum Source {
	Vector(Arc<gfx::Svg>),
	Raster(gfx::ImageData, [f32; 2]),
}

/// Reads and decodes a URL without baking SVG geometry into pixels.
fn load_url(url: &str) -> Option<Source> {
	let url = url.trim();
	if url == INVALID_URL {
		return None;
	}
	let bytes = if url.starts_with("data:") {
		decode_image_url(url)?
	} else {
		#[cfg(not(target_arch = "wasm32"))]
		{
			let path = url.strip_prefix("file://").unwrap_or(url);
			std::fs::read(path)
				.map_err(|error| tracing::debug!(path, %error, "cannot read CSS image"))
				.ok()?
		}
		#[cfg(target_arch = "wasm32")]
		{
			return None;
		}
	};
	if let Some(format) = stencil_image::Format::sniff(&bytes) {
		let bitmap = stencil_image::decode(format, &bytes, LIMITS)
			.map_err(|_| tracing::debug!(bytes = bytes.len(), "cannot decode CSS image"))
			.ok()?
			.premultiply();
		let size = [bitmap.width as f32, bitmap.height as f32];
		Some(Source::Raster(
			gfx::ImageData {
				width:  bitmap.width,
				height: bitmap.height,
				format: gfx::ImageFormat::Rgba8Premul,
				bytes:  bytemuck::cast_vec(bitmap.pixels),
			},
			size,
		))
	} else {
		let svg = stencil_image::svg::Svg::parse(&bytes)
			.map_err(|_| tracing::debug!(bytes = bytes.len(), "cannot parse SVG background"))
			.ok()?;
		Some(Source::Vector(Arc::new(gfx::Svg::new(svg.shared_tree()))))
	}
}

/// Decodes an image data URL, sharing the SVG background decoder's escaping.
pub(super) fn decode_image_url(url: &str) -> Option<Vec<u8>> {
	let rest = url.trim().strip_prefix("data:")?;
	let (meta, data) = rest.split_once(',')?;
	if !meta.to_ascii_lowercase().starts_with("image/") {
		return None;
	}
	let decoded = percent_decode(data);
	if meta.ends_with(";base64") {
		base64(&decoded)
	} else {
		Some(decoded)
	}
}

/// `%XX` decoding.
fn percent_decode(s: &str) -> Vec<u8> {
	let bytes = s.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%'
			&& i + 2 < bytes.len()
			&& let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
		{
			out.push(h << 4 | l);
			i += 3;
			continue;
		}
		out.push(bytes[i]);
		i += 1;
	}
	out
}

/// Value of a hex digit.
const fn hex(b: u8) -> Option<u8> {
	match b {
		b'0'..=b'9' => Some(b - b'0'),
		b'a'..=b'f' => Some(b - b'a' + 10),
		b'A'..=b'F' => Some(b - b'A' + 10),
		_ => None,
	}
}

/// Standard base64 decoding (whitespace ignored, padding optional).
fn base64(input: &[u8]) -> Option<Vec<u8>> {
	let value = |c: u8| -> Option<u32> {
		Some(match c {
			b'A'..=b'Z' => c - b'A',
			b'a'..=b'z' => c - b'a' + 26,
			b'0'..=b'9' => c - b'0' + 52,
			b'+' | b'-' => 62,
			b'/' | b'_' => 63,
			_ => return None,
		} as u32)
	};
	let mut out = Vec::with_capacity(input.len() * 3 / 4);
	let mut acc = 0u32;
	let mut bits = 0;
	for &c in input {
		if c == b'=' || c.is_ascii_whitespace() {
			continue;
		}
		acc = acc << 6 | value(c)?;
		bits += 6;
		if bits >= 8 {
			bits -= 8;
			out.push((acc >> bits) as u8);
			acc &= (1 << bits) - 1;
		}
	}
	Some(out)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn loads_local_svg_and_raster_files_and_refuses_the_invalid_url() {
		let dir = std::env::temp_dir().join(format!("stencil-ui-url-{}", std::process::id()));
		std::fs::create_dir_all(&dir).unwrap();
		let svg = dir.join("a.svg");
		std::fs::write(
			&svg,
			"<svg xmlns='http://www.w3.org/2000/svg' width='16' height='8'><rect width='16' \
			 height='8' fill='red'/></svg>",
		)
		.unwrap();
		let Source::Vector(drawing) = load_url(&svg.to_string_lossy()).unwrap() else {
			panic!("SVG geometry must stay vector");
		};
		assert_eq!(drawing.size(), [16.0, 8.0]);
		let file_url = format!("file://{}", svg.to_string_lossy());
		assert!(load_url(&file_url).is_some(), "file:// URLs read the path");
		let png = dir.join("b.png");
		let mut bytes = Vec::new();
		stencil_image::encode_png(3, 2, &[stencil_color::Rgba8::new(0, 0, 255, 255); 6], &mut bytes)
			.unwrap();
		std::fs::write(&png, bytes).unwrap();
		let Source::Raster(data, size) = load_url(&png.to_string_lossy()).unwrap() else {
			panic!("PNG must retain its raster pixels");
		};
		assert_eq!((size, data.width), ([3.0, 2.0], 3), "a raster's CSS size is its pixel size");
		assert_eq!(data.bytes, [0, 0, 255, 255].repeat(6));
		assert!(load_url(INVALID_URL).is_none());
		assert!(load_url(&dir.join("missing.svg").to_string_lossy()).is_none());
		std::fs::remove_dir_all(dir).unwrap();
	}

	#[test]
	fn base64_round_trip() {
		assert_eq!(base64(b"PHN2Zy8+").unwrap(), b"<svg/>");
	}
}
