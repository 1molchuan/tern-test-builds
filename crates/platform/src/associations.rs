//! URL schemes and file types the app handles (Electron's
//! `app.setAsDefaultProtocolClient` and electron-builder's
//! `protocols` / `fileAssociations`), and folders the app opens.
//!
//! Declared once as [`Associations`], they reach the system two ways:
//! packaged into the app (the macOS bundle's `Info.plist`, [`info_plist`])
//! or registered at run time for the current user ([`register`]): macOS
//! Launch Services (for an unbundled binary, through a small generated
//! launcher bundle), the Windows per-user registry
//! (`HKCU\Software\Classes`), the browser's `registerProtocolHandler` (only
//! `web+` schemes).
//!
//! Opening a registered link or file launches (or reaches) the app:
//! [`Event::OpenUrl`](crate::Event::OpenUrl) /
//! [`Event::OpenFiles`](crate::Event::OpenFiles). Where the system passes
//! them on the command line (Windows, the macOS launcher, Linux) it uses
//! [`OPEN_URL_FLAG`] and [`OPEN_FILE_FLAG`]; [`split_launch`] takes them back
//! out of `argv`.
//!
//! [`Associations::folders`] offers the app where the file browser has a
//! place for it, never as the folders' default: on macOS a Finder service
//! titled [`folder_action`] and a folder document type (folders dropped on
//! the Dock icon), on Windows a [`folder_action`] verb on folders and folder
//! backgrounds (Windows 11 lists it under "Show more options"), on Linux an
//! "Open With" choice for folders when the desktop already names their
//! default application (else declaring `inode/directory` would make the app
//! the one that opens them).
//!
//! [`Associations::terminal`] lists a terminal emulator where the desktop
//! has the user pick one; only Linux has such places (KDE's and Cinnamon's
//! default terminal, XFCE's preferred one, `xdg-terminal-exec`).

use std::path::PathBuf;

#[cfg(target_os = "android")]
use crate::android::associations as imp;
#[cfg(target_os = "ios")]
use crate::ios::associations as imp;
#[cfg(target_os = "linux")]
use crate::linux::associations as imp;
#[cfg(target_os = "macos")]
use crate::mac::associations as imp;
#[cfg(target_arch = "wasm32")]
use crate::web::associations as imp;
#[cfg(windows)]
use crate::win::associations as imp;
use crate::{AppIdentity, HostError};

/// Command-line flag that carries a URL to open (`--open-url URL`).
pub const OPEN_URL_FLAG: &str = "--open-url";
/// Command-line flag that carries a file to open (`--open-file PATH`).
pub const OPEN_FILE_FLAG: &str = "--open-file";

/// What the app handles.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Associations {
	/// URL schemes.
	pub schemes:    Vec<UrlScheme>,
	/// File types.
	pub file_types: Vec<FileType>,
	/// Whether the app opens folders, as
	/// [`Event::OpenFiles`](crate::Event::OpenFiles) carrying their paths (see
	/// the module docs for where it is offered).
	pub folders:    bool,
	/// Whether the app is a terminal emulator: started in a folder (a file
	/// manager's "Open Terminal Here") it opens a terminal there, and started
	/// as `<app> -e COMMAND [ARGS…]` it runs the command in one.
	pub terminal:   bool,
}

/// The title of the action opening a folder with `app`: `Open in <name>`.
pub fn folder_action(app: &AppIdentity) -> String {
	format!("Open in {}", app.name)
}

/// A URL scheme (`example://…`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UrlScheme {
	/// The scheme without `:` (lowercase ASCII letters, digits, `+`, `-`,
	/// `.`; on the web it must start with `web+`).
	pub scheme: String,
	/// What it is (`Example link`).
	pub name:   String,
}

/// A file type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileType {
	/// What it is (`Example workspace`).
	pub name:       String,
	/// Extensions without dots.
	pub extensions: Vec<String>,
	/// Media types (`text/markdown`).
	pub mime_types: Vec<String>,
	/// Whether the app edits or only views it.
	pub role:       FileRole,
	/// macOS uniform type identifier. `Some` for a type the app defines
	/// (exported in `Info.plist`, conforming to `public.data`); `None` for
	/// existing types, found from the extensions.
	pub uti:        Option<String>,
	/// Document icon (`.icns` on macOS, `.ico` on Windows) for types the app
	/// defines.
	pub icon:       Option<PathBuf>,
}

/// What the app does with a [`FileType`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FileRole {
	/// Opens and saves it.
	#[default]
	Editor,
	/// Only opens it.
	Viewer,
}

/// Registers `associations` for the current user.
///
/// The app becomes the default handler of its schemes (file types become "Open
/// With" choices; making the app their default is the user's call on every
/// platform; folders get the action the module docs list). Idempotent;
/// re-registers after the binary moved.
///
/// # Errors
/// The system refused, or the platform cannot register (the web: schemes
/// without the `web+` prefix, all file types).
pub fn register(app: &AppIdentity, associations: &Associations) -> Result<(), HostError> {
	let _span = tracing::debug_span!("register_associations").entered();
	let result = imp::register(app, associations);
	match &result {
		Ok(()) => tracing::debug!(
			schemes = associations.schemes.len(),
			file_types = associations.file_types.len(),
			"associations registered"
		),
		Err(error) => tracing::warn!(error = %error, "cannot register the associations"),
	}
	result
}

/// Undoes [`register`] (restoring the handlers the user had before where
/// the platform records them).
///
/// # Errors
/// The system refused.
pub fn unregister(app: &AppIdentity, associations: &Associations) -> Result<(), HostError> {
	let _span = tracing::debug_span!("unregister_associations").entered();
	let result = imp::unregister(app, associations);
	match &result {
		Ok(()) => tracing::debug!("associations unregistered"),
		Err(error) => tracing::warn!(error = %error, "cannot unregister the associations"),
	}
	result
}

/// Whether this app is the default handler of `scheme` (Electron's
/// `isDefaultProtocolClient`).
pub fn is_default_for_scheme(app: &AppIdentity, scheme: &str) -> bool {
	imp::is_default_for_scheme(app, scheme)
}

/// Whether [`register`] would leave the desktop entries as they are.
///
/// They are in place and the same as it would write now (this executable,
/// these types, the desktop's folder defaults): a launch need not register
/// again.
#[cfg(target_os = "linux")]
pub fn is_current(app: &AppIdentity, associations: &Associations) -> bool {
	imp::is_current(app, associations)
}

/// Whether a [`register`] for `app` is in place: what [`unregister`] would
/// take back (any build's, until it does).
#[cfg(windows)]
pub fn is_registered(app: &AppIdentity) -> bool {
	imp::is_registered(app)
}

/// The `Info.plist` of a macOS bundle for `app`.
///
/// It holds the identity, `version`, the
/// bundle's `executable` name, the `icon` file in `Contents/Resources`
/// (`CFBundleIconFile`, without `.icns`), `CFBundleURLTypes`,
/// `CFBundleDocumentTypes`
/// and `UTExportedTypeDeclarations` for the types with a
/// [`uti`](FileType::uti), for [`folders`](Associations::folders)
/// `public.folder` and an `NSServices` entry, `NSHighResolutionCapable`,
/// `NSSupportsAutomaticGraphicsSwitching`, `LSMinimumSystemVersion` 13.0,
/// and an `NSAppTransportSecurity` that lets web views load plain `http://`
/// from this machine (`localhost`, its subdomains, IP addresses) and the
/// local network (unqualified names, `.local`).
pub fn info_plist(
	app: &AppIdentity,
	associations: &Associations,
	executable: &str,
	version: &str,
	icon: Option<&str>,
) -> String {
	crate::plist::info_plist(app, associations, executable, version, icon)
}

/// A launch's open requests, taken out of its arguments.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
	/// The arguments without the open requests.
	pub args:  Vec<String>,
	/// URLs to open ([`OPEN_URL_FLAG`]).
	pub urls:  Vec<String>,
	/// Files to open ([`OPEN_FILE_FLAG`]).
	pub files: Vec<PathBuf>,
}

/// Splits [`OPEN_URL_FLAG`] and [`OPEN_FILE_FLAG`] (with their values, as
/// separate arguments or `--flag=value`) out of `args`. A flag without a
/// value is kept as an ordinary argument.
pub fn split_launch(args: Vec<String>) -> Launch {
	let mut launch = Launch::default();
	let mut args = args.into_iter();
	while let Some(arg) = args.next() {
		let (flag, inline) = match arg.split_once('=') {
			Some((flag, value)) => (flag.to_owned(), Some(value.to_owned())),
			None => (arg.clone(), None),
		};
		let is_url = flag == OPEN_URL_FLAG;
		if !is_url && flag != OPEN_FILE_FLAG {
			launch.args.push(arg);
			continue;
		}
		let Some(value) = inline.or_else(|| args.next()) else {
			launch.args.push(arg);
			continue;
		};
		if is_url {
			launch.urls.push(value);
		} else {
			launch.files.push(PathBuf::from(value));
		}
	}
	launch
}

#[cfg(test)]
mod tests {
	use super::*;

	fn strings(args: &[&str]) -> Vec<String> {
		args.iter().map(|arg| (*arg).to_owned()).collect()
	}

	#[test]
	fn open_requests_come_out_and_everything_else_stays_in_order() {
		let launch = split_launch(strings(&[
			"--repo",
			"/r",
			"--open-url",
			"example://x",
			"--open-file=/a b.txt",
			"--open-file",
			"/c",
			"tail",
		]));
		assert_eq!(launch.args, strings(&["--repo", "/r", "tail"]));
		assert_eq!(launch.urls, strings(&["example://x"]));
		assert_eq!(launch.files, vec![PathBuf::from("/a b.txt"), PathBuf::from("/c")]);
	}

	#[test]
	fn a_trailing_flag_without_value_is_an_ordinary_argument() {
		let launch = split_launch(strings(&["x", "--open-url"]));
		assert_eq!(launch.args, strings(&["x", "--open-url"]));
		assert!(launch.urls.is_empty());
	}
}
