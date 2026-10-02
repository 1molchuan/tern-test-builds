//! Shell services: opening URLs with other apps, showing files in the Files
//! app and the haptic that stands in for a beep (the trash is
//! [`crate::trash`]).

use std::path::Path;

use objc2::{msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::{NSDictionary, NSString, NSURL};

use super::uikit;
use crate::HostError;

/// Opens `url` with the app that handles its scheme.
pub fn open_url(url: &str) -> Result<(), HostError> {
	let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
		return Err(HostError::Failed(format!("not a URL: {url}")));
	};
	tracing::debug!("opening a url with another app");
	let options = NSDictionary::<NSString, AnyObject>::new();
	// SAFETY: `openURL:options:completionHandler:` takes a URL, an options
	// dictionary and an optional completion block.
	let _: () = unsafe {
		msg_send![
			&*uikit::application(),
			openURL: &*url,
			options: &*options,
			completionHandler: std::ptr::null::<AnyObject>()
		]
	};
	Ok(())
}

/// Shows `path` in the Files app (`shareddocuments:` URLs).
pub fn reveal(path: &Path) -> Result<(), HostError> {
	if !path.exists() {
		return Err(HostError::Failed(format!("{}: no such file", path.display())));
	}
	let file = NSURL::from_file_path(path)
		.ok_or_else(|| HostError::Failed(format!("{}: not a file URL", path.display())))?;
	let address = file
		.absoluteString()
		.map(|a| a.to_string())
		.unwrap_or_default();
	let files = address.replacen("file://", "shareddocuments://", 1);
	open_url(&files)
}

/// A warning haptic.
pub fn beep() {
	let Some(class) = objc2::runtime::AnyClass::get(c"UINotificationFeedbackGenerator") else {
		return;
	};
	// SAFETY: `new` makes a generator; `notificationOccurred:` takes a
	// `UINotificationFeedbackType`.
	unsafe {
		let generator: Retained<AnyObject> = msg_send![class, new];
		let _: () = msg_send![&*generator, notificationOccurred: uikit::FEEDBACK_WARNING];
	}
}
