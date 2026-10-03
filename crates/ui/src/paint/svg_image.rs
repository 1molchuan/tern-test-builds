//! `url("data:image/svg+xml;…")` background images: decoded, rasterized with
//! resvg at the device scale, uploaded once and cached by URL.

use rustc_hash::FxHashMap;

use crate::gfx;

/// Builds without use after which a cached image is released.
const MAX_AGE: u64 = 600;

/// A rasterized SVG.
struct Entry {
	/// Device scale it was rasterized at.
	scale: f32,
	/// Uploaded image (`None` when decoding failed; not retried at this scale).
	image: Option<gfx::ImageId>,
	/// Intrinsic size in CSS px.
	size:  [f32; 2],
	/// Build that last used it.
	used:  u64,
}

/// SVG image cache keyed by URL.
#[derive(Default)]
pub struct SvgCache {
	entries: FxHashMap<String, Entry>,
}

impl SvgCache {
	/// The uploaded image and intrinsic CSS size for `url`, rasterizing and
	/// uploading on first use at `scale`.
	pub fn get(
		&mut self,
		url: &str,
		scale: f32,
		gpu: &gfx::Gpu,
		renderer: &mut gfx::Renderer,
		frame: u64,
	) -> Option<(gfx::ImageId, [f32; 2])> {
		if let Some(entry) = self.entries.get_mut(url)
			&& entry.scale == scale
		{
			entry.used = frame;
			return entry.image.map(|id| (id, entry.size));
		}
		let raster = decode_data_url(url).and_then(|bytes| rasterize(&bytes, scale));
		let (image, size) = match raster {
			Some((data, size)) => (Some(renderer.upload_image(gpu, &data)), size),
			None => (None, [0.0, 0.0]),
		};
		let entry = Entry { scale, image, size, used: frame };
		if let Some(old) = self.entries.insert(url.to_owned(), entry)
			&& let Some(id) = old.image
		{
			renderer.remove_image(id);
		}
		image.map(|id| (id, size))
	}

	/// Releases images unused for a while.
	pub fn evict(&mut self, renderer: &mut gfx::Renderer, frame: u64) {
		self.entries.retain(|_, e| {
			let keep = e.used + MAX_AGE >= frame;
			if !keep && let Some(id) = e.image {
				renderer.remove_image(id);
			}
			keep
		});
	}
}

/// Decodes an SVG `data:` URL (percent-encoded or base64).
fn decode_data_url(url: &str) -> Option<Vec<u8>> {
	let rest = url.trim().strip_prefix("data:")?;
	let (meta, _) = rest.split_once(',')?;
	if !meta.to_ascii_lowercase().starts_with("image/svg+xml") {
		return None;
	}
	decode_image_url(url)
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

/// Rasterizes SVG bytes at `scale` device px per CSS px into premultiplied
/// RGBA, with the intrinsic CSS size.
pub(super) fn rasterize(bytes: &[u8], scale: f32) -> Option<(gfx::ImageData, [f32; 2])> {
	rasterize_limited(bytes, scale, stencil_image::Limits::NONE)
}

/// The shared SVG raster path, with a preallocation bound for external masks.
pub(super) fn rasterize_limited(
	bytes: &[u8],
	scale: f32,
	limits: stencil_image::Limits,
) -> Option<(gfx::ImageData, [f32; 2])> {
	let _span = tracing::trace_span!("svg_raster", bytes = bytes.len()).entered();
	let svg = stencil_image::svg::Svg::parse(bytes)
		.map_err(|_| {
			tracing::debug!(bytes = bytes.len(), "cannot parse SVG background");
		})
		.ok()?;
	let size = svg.size();
	if !limits
		.allow((size[0] * scale).ceil().max(1.0) as u32, (size[1] * scale).ceil().max(1.0) as u32)
	{
		return None;
	}
	if let Some(data) = super::turbulence::rasterize(svg.tree(), scale) {
		return Some((data, size));
	}
	let raster = svg
		.rasterize(scale, None, limits)
		.map_err(|_| {
			tracing::debug!(bytes = bytes.len(), scale, "cannot rasterize SVG background");
		})
		.ok()?;
	let data = gfx::ImageData {
		width:  raster.width,
		height: raster.height,
		format: gfx::ImageFormat::Rgba8Premul,
		bytes:  bytemuck::cast_vec(raster.pixels),
	};
	Some((data, size))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn decodes_the_page_noise_svg() {
		let url = "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='180' \
		           height='180'><filter id='n'><feTurbulence type='fractalNoise' \
		           baseFrequency='.85' numOctaves='2' stitchTiles='stitch'/><feColorMatrix \
		           values='0 0 0 0 .1  0 0 0 0 .1  0 0 0 0 .14  .16 0 0 0 0'/></filter><rect \
		           width='100%25' height='100%25' filter='url(%23n)'/></svg>";
		let bytes = decode_data_url(url).unwrap();
		let tree = usvg::Tree::from_data(&bytes, &usvg::Options::default()).unwrap();
		assert!(
			super::super::turbulence::rasterize(&tree, 2.0).is_some(),
			"page grain takes the Chrome-faithful path"
		);
		let (data, size) = rasterize(&bytes, 2.0).unwrap();
		assert_eq!(size, [180.0, 180.0]);
		assert_eq!((data.width, data.height), (360, 360));
		let alpha_sum: u64 = data.bytes.chunks(4).map(|p| u64::from(p[3])).sum();
		assert!(alpha_sum > 0, "noise has coverage");
	}

	#[test]
	fn base64_round_trip() {
		assert_eq!(base64(b"PHN2Zy8+").unwrap(), b"<svg/>");
	}
}
