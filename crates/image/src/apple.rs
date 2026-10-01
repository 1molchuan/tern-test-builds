//! Apple platforms: reduced JPEG decodes through `ImageIO`, whose subsampled
//! decode (`kCGImageSourceSubsampleFactor`) runs on the hardware JPEG
//! decoder where there is one: a 24 MP photo at ¼ in about 5 ms of CPU,
//! several times faster than any software decode, and unaffected by a busy
//! CPU.

use objc2_core_foundation::{
	CFBoolean, CFData, CFDictionary, CFNumber, CFString, CFType, CGPoint, CGRect, CGSize,
};
use objc2_core_graphics::{
	CGBitmapContextCreate, CGColorSpace, CGColorSpaceModel, CGContext, CGImage, CGImageAlphaInfo,
	CGImageByteOrderInfo,
};
use objc2_image_io::{
	CGImageSource, kCGImageSourceShouldCacheImmediately, kCGImageSourceSubsampleFactor,
};
use stencil_color::Rgba8;

use crate::Bitmap;

/// The JPEG `bytes` decoded by `ImageIO` at `1 / factor` (2 or 4), as stored
/// (EXIF orientation not applied), samples unconverted (drawn in the
/// image's own RGB color space, as the software decoders leave them).
/// `None` when `ImageIO` fails or the color model is not RGB.
pub fn subsampled(bytes: &[u8], factor: i32) -> Option<Bitmap> {
	let data = CFData::from_bytes(bytes);
	let factor = CFNumber::new_i32(factor);
	// SAFETY: immutable ImageIO key constants.
	let keys: [&CFString; 2] =
		unsafe { [kCGImageSourceSubsampleFactor, kCGImageSourceShouldCacheImmediately] };
	let values: [&CFType; 2] = [factor.as_ref(), CFBoolean::new(true).as_ref()];
	let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &values);
	// SAFETY: no options for the source; the image options map ImageIO's
	// keys to a number and a boolean, the types they document.
	let image = unsafe {
		CGImageSource::with_data(&data, None)?.image_at_index(0, Some(options.as_opaque()))
	}?;
	let space = CGImage::color_space(Some(&image))?;
	if CGColorSpace::model(Some(&space)) != CGColorSpaceModel::RGB {
		return None;
	}
	let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
	if width == 0 || height == 0 {
		return None;
	}
	let mut pixels = vec![Rgba8::TRANSPARENT; width.checked_mul(height)?];
	let info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;
	// SAFETY: `pixels` holds `height` rows of `width × 4` bytes and outlives
	// the context, which is dropped before `pixels` is read.
	let context = unsafe {
		CGBitmapContextCreate(
			pixels.as_mut_ptr().cast(),
			width,
			height,
			8,
			width * 4,
			Some(&space),
			info,
		)
	}?;
	#[expect(clippy::cast_precision_loss, reason = "image sides are far below 2^52")]
	let bounds = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width as f64, height as f64));
	CGContext::draw_image(Some(&context), bounds, Some(&image));
	drop(context);
	Some(Bitmap { width: u32::try_from(width).ok()?, height: u32::try_from(height).ok()?, pixels })
}
