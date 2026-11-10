//! The general pasteboard (`UIPasteboard`): text, HTML, a PNG or JPEG image,
//! file URLs and raw flavors of any UTI.

use std::sync::Arc;

use objc2::{ClassType, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSIndexSet, NSString, NSURL};

use super::uikit::UIPasteboard;
use crate::{ClipboardData, Image};

/// The UTI of HTML.
const HTML: &str = "public.html";
/// The UTI of JPEG images.
const JPEG: &str = "public.jpeg";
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

/// Whether the pasteboard holds text (`hasStrings`, which reads none of
/// it, so asking never shows the system's paste prompt).
pub fn has_text() -> bool {
	// SAFETY: `hasStrings` returns a `BOOL`.
	unsafe { msg_send![&*general(), hasStrings] }
}

/// Whether the pasteboard holds text or an image (`hasStrings`,
/// `hasImages`), what Paste takes; reads none of it, as [`has_text`].
pub fn has_content() -> bool {
	has_text() || {
		// SAFETY: `hasImages` returns a `BOOL`.
		let images: bool = unsafe { msg_send![&*general(), hasImages] };
		images
	}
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
		text:   text(),
		html:   data(HTML).map(|html| String::from_utf8_lossy_owned(html.to_vec())),
		image:  data(PNG)
			.and_then(|png| decode(stencil_image::Format::Png, &png.to_vec()))
			.or_else(|| {
				data(JPEG).and_then(|jpeg| decode(stencil_image::Format::Jpeg, &jpeg.to_vec()))
			}),
		files:  urls.map_or_default(|urls| {
			urls
				.iter()
				.filter(|u| u.isFileURL())
				.filter_map(|u| u.to_file_path())
				.collect()
		}),
		custom: Vec::new(),
	}
}

/// Each pasteboard item's types (UTIs), items in order.
fn item_types(board: &UIPasteboard) -> Vec<Vec<String>> {
	// SAFETY: `pasteboardTypesForItemSet:` with nil (every item) returns an
	// array holding each item's array of type strings, or nil.
	let types: Option<Retained<NSArray<NSArray<NSString>>>> =
		unsafe { msg_send![board, pasteboardTypesForItemSet: Option::<&NSIndexSet>::None] };
	types.map_or_default(|items| {
		items
			.iter()
			.map(|item| item.iter().map(|kind| kind.to_string()).collect())
			.collect()
	})
}

/// The distinct types (UTIs) of every pasteboard item, in pasteboard order.
pub fn types() -> Vec<String> {
	let mut types: Vec<String> = Vec::new();
	for kind in item_types(&general()).into_iter().flatten() {
		if !types.contains(&kind) {
			types.push(kind);
		}
	}
	types
}

/// The raw bytes of each of `types` present on the pasteboard, in pasteboard
/// order (items in order, each item's types in order; the first occurrence
/// of a type wins).
pub fn flavors(types: &[&str]) -> Vec<(String, Vec<u8>)> {
	let board = general();
	let mut found: Vec<(String, Vec<u8>)> = Vec::new();
	for (index, kinds) in item_types(&board).into_iter().enumerate() {
		for kind in kinds {
			if !types.contains(&kind.as_str()) || found.iter().any(|(k, _)| *k == kind) {
				continue;
			}
			let set = NSIndexSet::indexSetWithIndex(index);
			// SAFETY: `dataForPasteboardType:inItemSet:` takes a UTI and an
			// index set of existing items and returns their data of that
			// type, or nil.
			let data: Option<Retained<NSArray<AnyObject>>> = unsafe {
				msg_send![
					&*board,
					dataForPasteboardType: &*NSString::from_str(&kind),
					inItemSet: &*set
				]
			};
			let bytes = data
				.and_then(|data| data.firstObject())
				.and_then(|data| data.downcast::<NSData>().ok())
				.map(|data| data.to_vec());
			if let Some(bytes) = bytes {
				found.push((kind, bytes));
			}
		}
	}
	tracing::debug!(asked = types.len(), found = found.len(), "pasteboard flavors read");
	found
}

/// Replaces the pasteboard with one item holding `data`'s flavors, custom
/// flavors as `NSData` under their UTIs (empty data clears it).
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
	for (index, (kind, bytes)) in data.custom.iter().enumerate() {
		if !data.custom[..index].iter().any(|(k, _)| k == kind) {
			keys.push(NSString::from_str(kind));
			values.push(Retained::into_super(Retained::into_super(NSData::with_bytes(bytes))));
		}
	}
	let keys: Vec<&NSString> = keys.iter().map(|k| &**k).collect();
	let values: Vec<&AnyObject> = values.iter().map(|v| &**v).collect();
	let item = NSDictionary::from_slices(&keys, &values);
	let items = NSArray::from_retained_slice(&[item]);
	// SAFETY: `setItems:` takes an array of UTI → value dictionaries.
	let _: () = unsafe { msg_send![&*general(), setItems: &*items] };
}

/// The size and straight-alpha pixels of `bytes` in `format` as an image
/// at scale 1.
fn decode(format: stencil_image::Format, bytes: &[u8]) -> Option<Image> {
	let image = stencil_image::decode(format, bytes, stencil_image::Limits::NONE)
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
