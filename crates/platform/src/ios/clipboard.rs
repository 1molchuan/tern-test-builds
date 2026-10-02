//! The general pasteboard (`UIPasteboard`): text, HTML, a PNG image and
//! file URLs.

use std::sync::Arc;

use objc2::{ClassType, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSString, NSURL};

use super::uikit::UIPasteboard;
use crate::{ClipboardData, Image};

/// The UTI of HTML.
const HTML: &str = "public.html";
/// The UTI of PNG images.
const PNG: &str = "public.png";
/// The UTI of UTF-8 plain text.
const TEXT: &str = "public.utf8-plain-text";

/// The general pasteboard.
fn general() -> Retained<UIPasteboard> {
	// SAFETY: a class method returning the system-wide pasteboard.
	unsafe { msg_send![UIPasteboard::class(), generalPasteboard] }
}

/// The pasteboard's plain text.
pub fn text() -> Option<String> {
	// SAFETY: `string` returns the first item's text, or nil.
	let text: Option<Retained<NSString>> = unsafe { msg_send![&*general(), string] };
	text.map(|text| text.to_string())
}

/// Replaces the pasteboard with `text`.
pub fn set_text(text: &str) {
	// SAFETY: `setString:` takes a string.
	let _: () = unsafe { msg_send![&*general(), setString: &*NSString::from_str(text)] };
}

/// Every flavor on the pasteboard.
pub fn read() -> ClipboardData {
	let board = general();
	let data = |uti: &str| -> Option<Retained<NSData>> {
		// SAFETY: `dataForPasteboardType:` takes a UTI and returns the first
		// item's data of that type, or nil.
		unsafe { msg_send![&*board, dataForPasteboardType: &*NSString::from_str(uti)] }
	};
	// SAFETY: `URLs` returns the items' URLs, or nil.
	let urls: Option<Retained<NSArray<NSURL>>> = unsafe { msg_send![&*board, URLs] };
	ClipboardData {
		text:  text(),
		html:  data(HTML).map(|html| String::from_utf8_lossy(&html.to_vec()).into_owned()),
		image: data(PNG).and_then(|png| decode(&png.to_vec())),
		files: urls
			.map(|urls| {
				urls
					.iter()
					.filter(|u| u.isFileURL())
					.filter_map(|u| u.to_file_path())
					.collect()
			})
			.unwrap_or_default(),
	}
}

/// Replaces the pasteboard with one item holding `data`'s flavors (empty
/// data clears it).
pub fn write(data: &ClipboardData) {
	let mut keys: Vec<Retained<NSString>> = Vec::new();
	let mut values: Vec<Retained<AnyObject>> = Vec::new();
	if let Some(text) = &data.text {
		keys.push(NSString::from_str(TEXT));
		values.push(Retained::into_super(Retained::into_super(NSString::from_str(text))));
	}
	if let Some(html) = &data.html {
		keys.push(NSString::from_str(HTML));
		values.push(Retained::into_super(Retained::into_super(NSData::with_bytes(html.as_bytes()))));
	}
	if let Some(png) = data.image.as_ref().and_then(encode) {
		keys.push(NSString::from_str(PNG));
		values.push(Retained::into_super(Retained::into_super(NSData::with_bytes(&png))));
	}
	if let Some(url) = data
		.files
		.first()
		.and_then(|file| NSURL::from_file_path(file))
	{
		keys.push(NSString::from_str("public.file-url"));
		values.push(Retained::into_super(Retained::into_super(url)));
	}
	let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
	let values: Vec<&AnyObject> = values.iter().map(|v| &**v).collect();
	let item = NSDictionary::from_slices(&keys, &values);
	let items = NSArray::from_retained_slice(&[item]);
	// SAFETY: `setItems:` takes an array of UTI → value dictionaries.
	let _: () = unsafe { msg_send![&*general(), setItems: &*items] };
}

/// A PNG's size and straight-alpha pixels as an image at scale 1.
fn decode(bytes: &[u8]) -> Option<Image> {
	let image =
		stencil_image::decode(stencil_image::Format::Png, bytes, stencil_image::Limits::NONE)
			.inspect_err(|e| tracing::debug!(error = %e, "cannot decode the pasteboard image"))
			.ok()?;
	Some(Image {
		width:    image.width,
		height:   image.height,
		scale:    1.0,
		pixels:   Arc::from(image.pixels),
		template: false,
	})
}

/// `image` as an RGBA PNG; `None` when it has too few pixels.
fn encode(image: &Image) -> Option<Vec<u8>> {
	let len = image.width as usize * image.height as usize;
	let mut png = Vec::new();
	stencil_image::encode_png(image.width, image.height, image.pixels.get(..len)?, &mut png)
		.inspect_err(|e| tracing::debug!(error = %e, "cannot encode the pasteboard image"))
		.ok()?;
	Some(png)
}
