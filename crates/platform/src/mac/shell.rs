//! Desktop integration (Electron's `shell`): `NSWorkspace` opens URLs and
//! files and reveals them in Finder, `NSBeep` plays the alert sound (the
//! Trash is [`stencil_sys::trash`]).

use std::path::Path;

use objc2::rc::Retained;
use objc2_app_kit::{NSBeep, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};

use crate::HostError;

/// Opens `url` in its default app (browser, mail client, a custom scheme's
/// handler).
pub fn open_url(url: &str) -> Result<(), HostError> {
	let _span = tracing::debug_span!("open_url").entered();
	let parsed = NSURL::URLWithString(&NSString::from_str(url))
		.ok_or_else(|| HostError::Failed(stencil_i18n::tr!("shell.invalid_url", url = url)))?;
	let workspace = NSWorkspace::sharedWorkspace();
	// Asked first: `openURL` of a scheme no app claims puts up a modal "no
	// application set to open the URL" alert per call (a file's alert, which
	// offers to choose an app, stays).
	if !parsed.isFileURL() && workspace.URLForApplicationToOpenURL(&parsed).is_none() {
		tracing::debug!("no application opens the url");
		return Err(HostError::Failed(stencil_i18n::tr!("shell.no_application", target = url)));
	}
	if workspace.openURL(&parsed) {
		Ok(())
	} else {
		tracing::debug!("no application could open the url");
		Err(HostError::Failed(stencil_i18n::tr!("shell.no_application", target = url)))
	}
}

/// Opens `path` with its default app.
pub fn open_path(path: &Path) -> Result<(), HostError> {
	let _span = tracing::debug_span!("open_path").entered();
	let url = existing(path)?;
	if NSWorkspace::sharedWorkspace().openURL(&url) {
		Ok(())
	} else {
		tracing::debug!(path = %path.display(), "no application could open the path");
		Err(HostError::Failed(stencil_i18n::tr!(
			"shell.no_application",
			target = path.to_string_lossy()
		)))
	}
}

/// Opens Finder windows showing `path` selected.
pub fn reveal_path(path: &Path) -> Result<(), HostError> {
	let _span = tracing::debug_span!("reveal_path").entered();
	let url = existing(path)?;
	NSWorkspace::sharedWorkspace()
		.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
	Ok(())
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
	NSURL::from_file_path(path).ok_or_else(|| {
		HostError::Failed(stencil_i18n::tr!("shell.invalid_path", path = path.to_string_lossy()))
	})
}
