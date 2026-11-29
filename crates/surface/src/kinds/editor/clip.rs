//! What a native copy or cut of an editor's text puts on the clipboard
//! ([`super::edit`]): the text as drawn, with what its `decor` ranges stand
//! for in their place: the images ranges with a `blob` name (omp's image
//! chips) and the text behind the composer's pasted-text chips, so copying a
//! draft copies its screenshots and pastes instead of their `🖼 #1` and
//! `📄 #1` tokens.

use std::{fmt::Write as _, ops::Range, sync::Arc};

use stencil_encoding::base64::{Engine as _, STANDARD};
use stencil_image::{Format, Limits};
use stencil_input::Image;
use stencil_term::Surfaces;
use stencil_ui::ClipboardData;

use crate::{
	kinds::media::MAX_SIDE,
	view::{Attachment, AttachmentKind},
};

/// What a native copy or cut puts on the clipboard ([`super::Edited::copy`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Copied {
	/// The selected text, as drawn.
	pub text:  String,
	/// The `decor` ranges the selection holds whole, in order: each as a
	/// byte range of [`Self::text`] and the image blob it stands for, if
	/// it names one.
	pub decor: Vec<(Range<usize>, Option<String>)>,
}

impl Copied {
	/// Plain text, standing for nothing else.
	pub const fn text(text: String) -> Self {
		Self { text, decor: Vec::new() }
	}

	/// The clipboard's flavors: the text with each range whose text is the
	/// label of a pasted text among `attachments` (the composer's chips)
	/// replaced by that text, unless an image in it is a blob of `surfaces`
	/// (PNG, JPEG, GIF or WebP): then also HTML of that text with each such
	/// image in its place as a `data:` URL, and when that image is all the
	/// text holds (whitespace aside), the image itself instead of the text,
	/// so apps that paste pictures take it. An image whose blob is gone stays
	/// its text.
	pub fn clipboard(self, surfaces: &Surfaces, attachments: &[Attachment]) -> ClipboardData {
		let mut end = 0;
		let parts: Vec<(Range<usize>, Part<'_>)> = self
			.decor
			.iter()
			.filter_map(|(range, blob)| {
				// Decorations may overlap: the first standing for something wins.
				if range.start < end {
					return None;
				}
				let part = match blob {
					Some(id) => Part::Image(picture(surfaces, id)?),
					None => Part::Text(pasted(attachments, &self.text[range.clone()])?),
				};
				end = range.end;
				Some((range.clone(), part))
			})
			.collect();
		if !parts.iter().any(|(_, part)| matches!(part, Part::Image(_))) {
			return ClipboardData {
				text: Some(expand(self.text, &parts)),
				..ClipboardData::default()
			};
		}
		let html = html(&self.text, &parts);
		let alone = match parts.as_slice() {
			[(range, Part::Image(image))]
				if self.text[..range.start].trim().is_empty()
					&& self.text[range.end..].trim().is_empty() =>
			{
				bitmap(image)
			},
			_ => None,
		};
		ClipboardData {
			text: alone.is_none().then(|| expand(self.text, &parts)),
			html: Some(html),
			image: alone,
			..ClipboardData::default()
		}
	}
}

/// What a range of [`Copied::decor`] puts on the clipboard in its place.
enum Part<'a> {
	/// An image whose blob is at hand.
	Image(Shown<'a>),
	/// Pasted text the range is the label of.
	Text(&'a str),
}

/// An image of [`Copied::decor`] whose blob is at hand.
struct Shown<'a> {
	/// Its MIME type, as its bytes tell.
	mime:   &'static str,
	/// Its format.
	format: Format,
	/// The encoded image.
	bytes:  &'a [u8],
}

/// Blob `id` of `surfaces` as an image HTML can carry.
fn picture<'a>(surfaces: &'a Surfaces, id: &str) -> Option<Shown<'a>> {
	let bytes = surfaces.blob(id)?.bytes();
	let format = Format::sniff(bytes)?;
	Some(Shown { mime: mime(format)?, format, bytes })
}

/// The text the pasted text labeled `label` among `attachments` stands for,
/// when the program sent it.
fn pasted<'a>(attachments: &'a [Attachment], label: &str) -> Option<&'a str> {
	attachments
		.iter()
		.find(|a| a.kind == AttachmentKind::Text && a.label == label)?
		.expansion
		.as_deref()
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

/// `text` with each pasted text of `parts` (in order, not overlapping) in
/// place of its range; an image's range keeps its text.
fn expand(text: String, parts: &[(Range<usize>, Part<'_>)]) -> String {
	let mut pasted = parts
		.iter()
		.filter_map(|(range, part)| match part {
			Part::Text(content) => Some((range, *content)),
			Part::Image(_) => None,
		})
		.peekable();
	if pasted.peek().is_none() {
		return text;
	}
	let mut out = String::with_capacity(text.len());
	let mut at = 0;
	for (range, content) in pasted {
		out.push_str(&text[at..range.start]);
		out.push_str(content);
		at = range.end;
	}
	out.push_str(&text[at..]);
	out
}

/// `text` as an HTML fragment: its spaces kept (`pre-wrap`), its line
/// breaks as `<br>`, each of `parts` (in order, not overlapping) in place of
/// its range: pasted text as text, an image as an `<img>` with its bytes in
/// a `data:` URL and the range's text as its `alt`.
fn html(text: &str, parts: &[(Range<usize>, Part<'_>)]) -> String {
	let mut out = String::from(r#"<div style="white-space: pre-wrap">"#);
	let mut at = 0;
	for (range, part) in parts {
		escape(&mut out, &text[at..range.start], false);
		match part {
			Part::Text(content) => escape(&mut out, content, false),
			Part::Image(image) => {
				let _ = write!(out, r#"<img src="data:{};base64,"#, image.mime);
				STANDARD.encode_string(image.bytes, &mut out);
				out.push_str(r#"" alt=""#);
				escape(&mut out, &text[range.clone()], true);
				out.push_str(r#"">"#);
			},
		}
		at = range.end;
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
