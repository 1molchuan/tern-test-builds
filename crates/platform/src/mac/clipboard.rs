//! The general pasteboard (Electron's `clipboard`): plain text
//! (`public.utf8-plain-text`), HTML (`public.html`), a bitmap (PNG or TIFF
//! read, PNG written) and file URLs.

use objc2::{
	AnyThread,
	rc::Retained,
	runtime::{AnyObject, ProtocolObject},
};
use objc2_app_kit::{
	NSBitmapImageFileType, NSBitmapImageRep, NSBitmapImageRepPropertyKey, NSPasteboard,
	NSPasteboardItem, NSPasteboardType, NSPasteboardTypeHTML, NSPasteboardTypePNG,
	NSPasteboardTypeString, NSPasteboardTypeTIFF, NSPasteboardWriting,
};
use objc2_core_graphics::{
	CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
	kCGColorSpaceSRGB,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSPoint, NSRect, NSSize, NSString, NSURL};
use stencil_color::PremulRgba8;

use super::{drag, menu};
use crate::{ClipboardData, Image};

/// Every flavor on the general pasteboard.
pub fn read() -> ClipboardData {
	let pasteboard = NSPasteboard::generalPasteboard();
	// SAFETY: immutable AppKit pasteboard-type constants.
	let (html, png, tiff) =
		unsafe { (NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
	let _span = tracing::debug_span!("clipboard_read").entered();
	let dropped = drag::read(&pasteboard);
	ClipboardData {
		text:  dropped.text,
		html:  pasteboard.stringForType(html).map(|html| html.to_string()),
		image: pasteboard
			.dataForType(png)
			.or_else(|| pasteboard.dataForType(tiff))
			.and_then(|data| decode(&data)),
		files: dropped.files,
	}
}

/// Replaces the general pasteboard's contents with `data`: one item holding
/// the text, HTML and image (PNG), then one item per file URL.
pub fn write(data: &ClipboardData) {
	let pasteboard = NSPasteboard::generalPasteboard();
	pasteboard.clearContents();
	// SAFETY: immutable AppKit pasteboard-type constants.
	let (string, html, png) =
		unsafe { (NSPasteboardTypeString, NSPasteboardTypeHTML, NSPasteboardTypePNG) };
	let item = NSPasteboardItem::new();
	let mut filled = false;
	let mut set = |value: Option<&str>, kind: &NSPasteboardType| {
		if let Some(value) = value {
			filled |= item.setString_forType(&NSString::from_str(value), kind);
		}
	};
	set(data.text.as_deref(), string);
	set(data.html.as_deref(), html);
	if let Some(image) = &data.image {
		if let Some(encoded) = encode(image) {
			filled |= item.setData_forType(&encoded, png);
		} else {
			tracing::warn!(
				width = image.width,
				height = image.height,
				"cannot encode the clipboard image"
			);
		}
	}
	tracing::debug!(
		text = data.text.as_ref().map(String::len),
		html = data.html.as_ref().map(String::len),
		image = data.image.is_some(),
		files = data.files.len(),
		"clipboard written"
	);
	let mut writers: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = Vec::new();
	if filled {
		writers.push(ProtocolObject::from_retained(item));
	}
	writers.extend(
		data
			.files
			.iter()
			.filter_map(NSURL::from_file_path)
			.map(ProtocolObject::from_retained),
	);
	if !writers.is_empty() {
		pasteboard.writeObjects(&NSArray::from_retained_slice(&writers));
	}
}

/// Plain text on the general pasteboard.
pub fn text() -> Option<String> {
	// SAFETY: immutable AppKit pasteboard-type constant.
	let kind = unsafe { NSPasteboardTypeString };
	NSPasteboard::generalPasteboard()
		.stringForType(kind)
		.map(|text| text.to_string())
}

/// Replaces the general pasteboard's contents with plain text.
pub fn set_text(text: &str) {
	let pasteboard = NSPasteboard::generalPasteboard();
	pasteboard.clearContents();
	// SAFETY: immutable AppKit pasteboard-type constant.
	let kind = unsafe { NSPasteboardTypeString };
	pasteboard.setString_forType(&NSString::from_str(text), kind);
}

/// `image` as PNG data, through the `NSBitmapImageRep` of its `NSImage`.
fn encode(image: &Image) -> Option<Retained<NSData>> {
	let rep = menu::image(image)?
		.representations()
		.firstObject()?
		.downcast::<NSBitmapImageRep>()
		.ok()?;
	let properties = NSDictionary::<NSBitmapImageRepPropertyKey, AnyObject>::new();
	// SAFETY: an empty properties dictionary is valid for every file type.
	unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &properties) }
}

/// Decodes PNG or TIFF `data` (its first image) to straight-alpha sRGB RGBA8
/// at scale 1.
fn decode(data: &NSData) -> Option<Image> {
	let rep = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), data)?;
	let image = rep.CGImage()?;
	let width = CGImage::width(Some(&image));
	let height = CGImage::height(Some(&image));
	let row = width.checked_mul(4)?;
	if width == 0 || height == 0 {
		return None;
	}
	let mut premul = vec![PremulRgba8::default(); width.checked_mul(height)?];
	// SAFETY: immutable CoreGraphics color-space name constant.
	let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
	let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
	// SAFETY: `premul` holds `height` rows of `row` bytes (4 per pixel) and
	// outlives the context, which is dropped before `premul` is read.
	let context = unsafe {
		CGBitmapContextCreate(premul.as_mut_ptr().cast(), width, height, 8, row, Some(&space), info)
	}?;
	#[expect(clippy::cast_precision_loss, reason = "image sides are far below 2^52")]
	let bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(width as f64, height as f64));
	CGContext::draw_image(Some(&context), bounds, Some(&image));
	drop(context);
	Some(Image {
		width:    u32::try_from(width).ok()?,
		height:   u32::try_from(height).ok()?,
		scale:    1.0,
		pixels:   premul.iter().map(|pixel| pixel.unpremultiply()).collect(),
		template: false,
	})
}
