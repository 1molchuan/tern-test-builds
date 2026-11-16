//! `tern-loader`: the executable of Tern's macOS bundle, run as
//! `Tern.app/Contents/MacOS/tern` and as the menu bar icon's helper app
//! `Tern.app/Contents/Helpers/Tern Tray.app/Contents/MacOS/tern`. It holds
//! none of Tern: it loads the library the bundle carries,
//! `Tern.app/Contents/Frameworks/libtern.dylib` (`tern bundle --lib`, built
//! from `stencil-tern` with `cfg(tern_dylib)`), and runs its `tern_main` as
//! its own `main`, exiting with its code.
//!
//! Each app needs an executable of its own: macOS takes a process for the
//! app whose bundle holds its executable (Launch Services, privacy), and
//! code signing takes no link for a bundle's executable. As loaders the two
//! copies are small, and the apps share one copy of Tern. `tern bundle`
//! gives the helper's copy a Mach-O UUID of its own: macOS takes two apps
//! whose executables share one for each other.
//!
//! The library is `lib<name>.dylib`, `<name>` this executable's file name,
//! in the `Contents/Frameworks` of the nearest bundle above it that carries
//! one ([`library`]), symlinks resolved first, so a `tern` command-line link
//! finds it too. Packaging renames this binary `tern`
//! (`tools/build/package-tern.sh`). Elsewhere Tern is the `tern` binary
//! itself, and this loader only says so.

#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[cfg(target_os = "macos")]
fn main() -> ExitCode {
	match load() {
		Ok(tern_main) => tern_main(),
		Err(error) => {
			eprintln!("tern: {error}");
			ExitCode::FAILURE
		},
	}
}

#[cfg(not(target_os = "macos"))]
fn main() -> ExitCode {
	eprintln!("tern-loader is the executable of Tern's macOS bundle; run tern itself here");
	ExitCode::FAILURE
}

/// Loads Tern's library ([`library`]) and finds its entry point,
/// `stencil_tern::tern_main`.
///
/// # Errors
/// What to tell the user: this executable or the library is not found, or
/// dyld refuses to load the library or finds no entry point in it.
#[cfg(target_os = "macos")]
fn load() -> Result<fn() -> ExitCode, String> {
	use std::{ffi::CString, os::unix::ffi::OsStrExt as _};

	let exe = std::env::current_exe()
		.and_then(std::fs::canonicalize)
		.map_err(|error| format!("cannot find this executable: {error}"))?;
	let library =
		library(&exe).ok_or_else(|| format!("no bundle holding {} carries Tern", exe.display()))?;
	let path = CString::new(library.as_os_str().as_bytes())
		.map_err(|_| format!("{}: the path holds a NUL", library.display()))?;
	// SAFETY: `path` is a NUL-terminated path. Loading runs the library's
	// static initializers, Tern's own.
	let handle = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
	if handle.is_null() {
		return Err(dyld_error(&library));
	}
	// SAFETY: `handle` is the library just loaded; the name is a C string.
	let entry = unsafe { libc::dlsym(handle, c"tern_main".as_ptr()) };
	if entry.is_null() {
		return Err(dyld_error(&library));
	}
	// SAFETY: `tern_main` is `fn() -> ExitCode` (`stencil_tern::tern_main`),
	// built by the same compiler in the same build as this loader, so the
	// Rust ABI and `ExitCode` agree. The library stays loaded for good.
	Ok(unsafe { std::mem::transmute::<*mut libc::c_void, fn() -> ExitCode>(entry) })
}

/// dyld's last error on this thread, about `library`.
#[cfg(target_os = "macos")]
fn dyld_error(library: &Path) -> String {
	// SAFETY: `dlerror` returns this thread's last dyld error or null.
	let error = unsafe { libc::dlerror() };
	let why = if error.is_null() {
		String::from("unknown error")
	} else {
		// SAFETY: a non-null `dlerror` is a C string valid until the next
		// dyld call on this thread.
		unsafe { std::ffi::CStr::from_ptr(error) }
			.to_string_lossy()
			.into_owned()
	};
	format!("cannot load {}: {why}", library.display())
}

/// `Contents/Frameworks/lib<name>.dylib` of the nearest bundle above
/// executable `exe` (named `<name>`) that carries it: the app's own for the
/// app's executable (`App.app/Contents/MacOS/app`), the app's for a helper
/// app it carries (`App.app/Contents/Helpers/Helper.app/Contents/MacOS/app`).
/// `None` when no bundle above `exe` carries one.
#[cfg(any(target_os = "macos", test))]
fn library(exe: &Path) -> Option<PathBuf> {
	let name = format!("lib{}.dylib", exe.file_name()?.to_str()?);
	exe.ancestors()
		.filter(|dir| dir.ends_with("Contents"))
		.map(|contents| contents.join("Frameworks").join(&name))
		.find(|library| library.is_file())
}

#[cfg(test)]
mod tests {
	use std::fs;

	use super::library;

	#[test]
	fn the_app_and_its_helper_load_the_apps_library() {
		let root = tempfile::tempdir().expect("a temporary folder");
		let app = root.path().join("App.app/Contents");
		let exe = app.join("MacOS/app");
		let helper = app.join("Helpers/App Helper.app/Contents/MacOS/app");
		assert_eq!(library(&exe), None, "no library yet");
		fs::create_dir_all(app.join("Frameworks")).expect("the frameworks folder");
		let carried = app.join("Frameworks/libapp.dylib");
		fs::write(&carried, "").expect("the library");
		assert_eq!(library(&exe), Some(carried.clone()));
		assert_eq!(library(&helper), Some(carried));
		assert_eq!(library(&app.join("MacOS/other")), None, "named after the executable");
	}
}
