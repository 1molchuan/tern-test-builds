//! What a native copy or cut of an editor's text puts on the clipboard
//! ([`super::edit`]): the text as drawn, and the images its `decor` ranges
//! with a `blob` stand for (omp's attachment tokens), so copying a draft
//! copies its pasted screenshots instead of their `🖼 #1` tokens.

use std::{fmt::Write as _, ops::Range, sync::Arc};

use stencil_encoding::base64::{Engine as _, STANDARD};
use stencil_image::{Format, Limits};
use stencil_input::Image;
use stencil_term::Surfaces;
use stencil_ui::ClipboardData;

use crate::kinds::media::MAX_SIDE;

/// What a native copy or cut puts on the clipboard ([`super::Edited::copy`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copied {
	/// The selected text, as drawn.
	pub text:   String,
	/// The images in it, in order: each `decor` range with a `blob` the
	/// selection holds whole, as a byte range of [`Self::text`] and the
	/// blob's id.
	pub images: Vec<(Range<usize>, String)>,
}

impl Copied {
	/// Plain text, without images.
	pub const fn text(text: String) -> Self {
		Self { text, images: Vec::new() }
	}

	/// The clipboard's flavors. The text alone, unless an image in it is a
	/// blob of `surfaces` (PNG, JPEG, GIF or WebP): then also HTML of the
	/// text with each such image in its place as a `data:` URL, and when
	/// that image is all the text holds (whitespace aside), the image itself
	/// instead of the text, so apps that paste pictures take it. An image
	/// whose blob is gone stays its text.
	pub fn clipboard(self, surfaces: &Surfaces) -> ClipboardData {
		let images: Vec<Shown<'_>> = self
			.images
			.iter()
			.filter_map(|(range, id)| {
				let bytes = surfaces.blob(id)?.bytes();
				let format = Format::sniff(bytes)?;
				Some(Shown { range: range.clone(), mime: mime(format)?, format, bytes })
			})
			.collect();
		if images.is_empty() {
			return ClipboardData { text: Some(self.text), ..ClipboardData::default() };
		}
		let html = html(&self.text, &images);
		let alone = match images.as_slice() {
			[only]
				if self.text[..only.range.start].trim().is_empty()
					&& self.text[only.range.end..].trim().is_empty() =>
			{
				bitmap(only)
			},
			_ => None,
		};
		ClipboardData {
			text: alone.is_none().then_some(self.text),
			html: Some(html),
			image: alone,
			..ClipboardData::default()
		}
	}
}

/// An image of [`Copied::images`] whose blob is at hand.
struct Shown<'a> {
	/// Its byte range in the text.
	range:  Range<usize>,
	/// Its MIME type, as its bytes tell.
	mime:   &'static str,
	/// Its format.
	format: Format,
	/// The encoded image.
	bytes:  &'a [u8],
}

/// The MIME type of `format` when HTML can carry it.
const fn mime(format: Format) -> Option<&'static str> {
	match format {
		Format::Png => Some("image/png"),
		Format::Jpeg => Some("image/jpeg"),
		Format::Gif => Some("image/gif"),
		Format::Webp => Some("image/webp"),
		_ => None,
	}
}

/// `text` as an HTML fragment: its spaces kept (`pre-wrap`), its line
/// breaks as `<br>`, each of `images` (in order, not overlapping) as an
/// `<img>` with its bytes in a `data:` URL and the text it replaces as its
/// `alt`.
fn html(text: &str, images: &[Shown<'_>]) -> String {
	let mut out = String::from(r#"<div style="white-space: pre-wrap">"#);
	let mut at = 0;
	for image in images {
		if image.range.start < at {
			continue;
		}
		escape(&mut out, &text[at..image.range.start], false);
		let _ = write!(out, r#"<img src="data:{};base64,"#, image.mime);
		STANDARD.encode_string(image.bytes, &mut out);
		out.push_str(r#"" alt=""#);
		escape(&mut out, &text[image.range.clone()], true);
		out.push_str(r#"">"#);
		at = image.range.end;
	}
	escape(&mut out, &text[at..], false);
	out.push_str("</div>");
	out
}

/// Appends `text` escaped for HTML text, or for a quoted attribute value
/// (`attr`); outside an attribute a line break becomes `<br>`.
fn escape(out: &mut String, text: &str, attr: bool) {
	for c in text.chars() {
		match c {
			'&' => out.push_str("&amp;"),
			'<' => out.push_str("&lt;"),
			'>' => out.push_str("&gt;"),
			'"' if attr => out.push_str("&quot;"),
			'\n' if !attr => out.push_str("<br>"),
			c => out.push(c),
		}
	}
}

/// `image` decoded for the clipboard's picture flavor; `None` when it does
/// not decode or exceeds what Tern draws ([`MAX_SIDE`]).
fn bitmap(image: &Shown<'_>) -> Option<Image> {
	let limits = Limits { side: MAX_SIDE, pixels: u64::from(MAX_SIDE) * u64::from(MAX_SIDE) };
	let decoded = stencil_image::decode(image.format, image.bytes, limits)
		.inspect_err(|error| tracing::debug!(%error, "a copied image did not decode"))
		.ok()?;
	Some(Image {
		width:    decoded.width,
		height:   decoded.height,
		scale:    1.0,
		pixels:   Arc::from(decoded.pixels),
		template: false,
	})
}
