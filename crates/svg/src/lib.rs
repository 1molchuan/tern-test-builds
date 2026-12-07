//! SVG documents without a renderer: XML parsing (including SVGZ), selector
//! matching and a CSS cascade, a host-independent evaluator for drawing and
//! geometry queries, and a resolved vector tree. Load a [`Tree`] from XML or a
//! byte stream, serialize it back to SVG, or use [`probe`] to read the
//! intrinsic size without resolving the document body.

use std::{io::Read, ops::ControlFlow, str};

use flate2::bufread::GzDecoder;
use stencil_math::Size;
pub use stencil_path::{FillRule, LineCap, LineJoin, Path, PathBuilder, PathSink, StrokeStyle};

/// SVG document loading errors.
pub mod error;
/// Host-independent SVG traversal, resource resolution, drawing, and geometry
/// queries.
pub mod eval;
/// SVG parsing, resource resolution, and serialization options.
pub mod options;
/// SVG text placement, with shaping and outlines supplied by the host.
pub mod text;
/// The resolved SVG scene tree.
pub mod tree;
/// SVG length, angle, transform, and viewBox parsing.
pub mod units;
/// SVG XML serialization for resolved trees.
pub mod write;
/// XML parsing for SVG documents.
pub mod xml;

pub use self::{
	error::*,
	options::*,
	text::{
		ColorGlyph, Shaper, SharedShaper, TextFlow, TypesetGlyph, TypesetMetrics, TypesetSpan,
		Typesetter,
	},
	tree::*,
};

const MAX_SVGZ_BYTES: usize = 64 * 1024 * 1024;

/// Decompresses a gzip-compressed SVG document, up to 64 MiB of output.
///
/// # Errors
///
/// Returns [`Error::MalformedGZip`] if the gzip stream is invalid or if its
/// decompressed contents exceed the size limit.
pub fn decompress_svgz(data: &[u8]) -> Result<Vec<u8>, Error> {
	let mut output = Vec::new();
	GzDecoder::new(data)
		.take(MAX_SVGZ_BYTES as u64 + 1)
		.read_to_end(&mut output)
		.map_err(|_| Error::MalformedGZip)?;
	if output.len() > MAX_SVGZ_BYTES {
		return Err(Error::MalformedGZip);
	}
	Ok(output)
}

/// Reads the SVG's intrinsic size from its root tag, including for gzip input.
/// Stylesheets in the body and host-specific options do not affect this probe.
pub fn probe(bytes: &[u8]) -> Option<Size> {
	const HEAD: usize = 512;
	if bytes.starts_with(&[0x1f, 0x8b]) {
		let mut decoder = GzDecoder::new(bytes);
		let mut head = Vec::with_capacity(HEAD);
		let mut limit = HEAD;
		loop {
			let remaining = limit - head.len();
			let read = decoder
				.by_ref()
				.take(remaining as u64)
				.read_to_end(&mut head);
			match probe_prefix(&head) {
				ControlFlow::Break(size) => return size,
				ControlFlow::Continue(()) => {},
			}
			if !read.is_ok_and(|read| read == remaining) || limit == MAX_SVGZ_BYTES {
				return None;
			}
			limit = (limit * 2).min(MAX_SVGZ_BYTES);
		}
	}
	let mut len = bytes.len().min(HEAD);
	loop {
		match probe_prefix(&bytes[..len]) {
			ControlFlow::Break(size) => return size,
			ControlFlow::Continue(()) if len == bytes.len() => return None,
			ControlFlow::Continue(()) => len = len.saturating_mul(2).min(bytes.len()),
		}
	}
}

fn probe_prefix(bytes: &[u8]) -> ControlFlow<Option<Size>> {
	let (text, invalid) = match str::from_utf8(bytes) {
		Ok(text) => (text, false),
		Err(error) => (
			str::from_utf8(&bytes[..error.valid_up_to()]).expect("the valid UTF-8 prefix"),
			error.error_len().is_some(),
		),
	};
	let start = text.strip_prefix('\u{feff}').unwrap_or(text);
	if start
		.bytes()
		.find(|&b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
		.is_some_and(|b| b != b'<')
	{
		return ControlFlow::Break(None);
	}
	// Try only through a greater-than sign so a partly read tag name does not
	// look like a malformed namespace prefix, or a partial DOCTYPE like a tag.
	if let Some(end) = text.rfind('>') {
		match eval::probe_head(&text[..=end]) {
			Ok(size) => return ControlFlow::Break(size),
			Err(xml::Error::UnexpectedEof(_)) => {},
			Err(_) => return ControlFlow::Break(None),
		}
	}
	if invalid {
		return ControlFlow::Break(None);
	}
	ControlFlow::Continue(())
}
