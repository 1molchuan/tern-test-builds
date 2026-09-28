//! The repository's `assets/` (fonts, seed documents): read from disk on
//! native hosts, compiled into the binary on wasm32, which has no filesystem.

use std::{borrow::Cow, io};

/// The assets directory: `$STENCIL_ASSETS`, else the app bundle's
/// `Resources/assets`, else the repository's `assets/`.
#[cfg(not(target_arch = "wasm32"))]
pub fn dir() -> std::path::PathBuf {
	use std::path::PathBuf;

	if let Some(dir) = std::env::var_os("STENCIL_ASSETS") {
		return PathBuf::from(dir);
	}
	if let Ok(exe) = std::env::current_exe()
		&& let Some(bundled) = exe.parent().map(|dir| dir.join("../Resources/assets"))
		&& bundled.is_dir()
	{
		return bundled;
	}
	PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"))
}

/// Contents of `assets/<path>` (`/`-separated, e.g. `fonts/GeistVariable.ttf`).
///
/// # Errors
/// The file cannot be read (native) or is not one of the embedded assets
/// (wasm32, [`io::ErrorKind::NotFound`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn read(path: &str) -> io::Result<Cow<'static, [u8]>> {
	std::fs::read(dir().join(path)).map(Cow::Owned)
}

/// Contents of `assets/<path>` (`/`-separated, e.g. `fonts/GeistVariable.ttf`).
///
/// # Errors
/// The file cannot be read (native) or is not one of the embedded assets
/// (wasm32, [`io::ErrorKind::NotFound`]).
#[cfg(target_arch = "wasm32")]
pub fn read(path: &str) -> io::Result<Cow<'static, [u8]>> {
	EMBEDDED
		.iter()
		.find(|(name, _)| *name == path)
		.map(|&(_, data)| Cow::Borrowed(data))
		.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no embedded asset {path}")))
}

/// Every asset the app reads, by path under `assets/`.
#[cfg(target_arch = "wasm32")]
const EMBEDDED: [(&str, &[u8]); 8] = {
	macro_rules! asset {
		($path:literal) => {
			($path, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/", $path)))
		};
	}
	[
		asset!("fonts/GeistVariable.ttf"),
		asset!("fonts/BerkeleyMonoNerdFont-Regular.ttf"),
		asset!("fonts/BerkeleyMonoNerdFont-Medium.ttf"),
		asset!("fonts/Excalifont-Regular.ttf"),
		asset!("seeds/auth-architecture.md"),
		asset!("seeds/incident-0412-postmortem.md"),
		asset!("seeds/request-flow.mmd"),
		asset!("seeds/session-lifecycle.mmd"),
	]
};
