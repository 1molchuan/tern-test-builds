//! Desktop integration (Electron's `shell`): `NSWorkspace` opens URLs and
//! files and reveals them in Finder, `NSFileManager` moves them to the
//! Trash, `NSBeep` plays the alert sound.

use std::path::Path;

use objc2::rc::Retained;
use objc2_app_kit::{NSBeep, NSWorkspace};
use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

use crate::HostError;

/// Opens `url` in its default app (browser, mail client, a custom scheme's
/// handler).
pub fn open_url(url: &str) -> Result<(), HostError> {
	let parsed = NSURL::URLWithString(&NSString::from_str(url))
		.ok_or_else(|| HostError::Failed(format!("not a valid URL: {url}")))?;
	if NSWorkspace::sharedWorkspace().openURL(&parsed) {
		Ok(())
	} else {
		Err(HostError::Failed(format!("no application could open {url}")))
	}
}

/// Opens `path` with its default app.
pub fn open_path(path: &Path) -> Result<(), HostError> {
	let url = existing(path)?;
	if NSWorkspace::sharedWorkspace().openURL(&url) {
		Ok(())
	} else {
		Err(HostError::Failed(format!("no application could open {}", path.display())))
	}
}

/// Opens Finder windows showing `path` selected.
pub fn reveal_path(path: &Path) -> Result<(), HostError> {
	let url = existing(path)?;
	NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
	Ok(())
}

/// Moves `path` to the Trash.
pub fn trash_path(path: &Path) -> Result<(), HostError> {
	let url = file_url(path)?;
	NSFileManager::defaultManager()
		.trashItemAtURL_resultingItemURL_error(&url, None)
		.map_err(|error| HostError::Failed(error.localizedDescription().to_string()))
}

/// Plays the system alert sound.
pub fn beep() {
	NSBeep();
}

/// The file URL of `path`, which must exist (`NSWorkspace` fails silently
/// otherwise).
fn existing(path: &Path) -> Result<Retained<NSURL>, HostError> {
	std::fs::symlink_metadata(path)
		.map_err(|error| HostError::Failed(format!("{}: {error}", path.display())))?;
	file_url(path)
}

/// The file URL of `path`.
fn file_url(path: &Path) -> Result<Retained<NSURL>, HostError> {
	NSURL::from_file_path(path)
		.ok_or_else(|| HostError::Failed(format!("not a valid path: {}", path.display())))
}
