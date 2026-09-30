//! `<app> bundle`: packages the running executable as a macOS app bundle
//! (`<Name>.app`) declaring the app's identity, icon, URL schemes and file
//! types ([`stencil_platform::info_plist`]), so Launch Services, the Dock
//! and notifications know it.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use stencil_platform::{AppIdentity, Associations};

/// Why a bundle could not be written.
#[derive(Debug, thiserror::Error)]
pub enum BundleError {
	/// The running executable could not be found.
	#[error("cannot find the running executable: {0}")]
	Executable(io::Error),
	/// The destination exists and is not an app bundle (it is left alone).
	#[error("{} exists and is not an app bundle", .0.display())]
	NotABundle(PathBuf),
	/// A file type's document icon is missing or unreadable.
	#[error("document icon {}: {source}", path.display())]
	Icon {
		/// The icon.
		path:   PathBuf,
		/// The I/O error.
		source: io::Error,
	},
	/// Writing the bundle failed.
	#[error("{}: {source}", path.display())]
	Write {
		/// What was being written.
		path:   PathBuf,
		/// The I/O error.
		source: io::Error,
	},
}

/// Attaches the path being written to an I/O error.
fn at(path: &Path) -> impl FnOnce(io::Error) -> BundleError + '_ {
	move |source| BundleError::Write { path: path.to_owned(), source }
}

/// Writes `<out>/<name>.app` for `app` (replacing an earlier bundle there):
/// `Contents/MacOS/<exe>` copied from the running executable,
/// `Contents/Info.plist` declaring `associations` at `version`,
/// `Contents/PkgInfo`, and the app icon (`<exe>.icns`, from
/// [`AppIdentity::icon`]) and the file types' document icons in
/// `Contents/Resources`. Returns the bundle's path.
///
/// # Errors
/// See [`BundleError`].
pub fn write(
	app: &AppIdentity,
	associations: &Associations,
	out: &Path,
	version: &str,
) -> Result<PathBuf, BundleError> {
	let exe = std::env::current_exe().map_err(BundleError::Executable)?;
	let exe_name = exe
		.file_name()
		.map_or_else(|| app.name.clone(), |name| name.to_string_lossy().into_owned());
	let bundle = out.join(format!("{}.app", app.name));
	if bundle.exists() {
		if !bundle.join("Contents/Info.plist").is_file() {
			return Err(BundleError::NotABundle(bundle));
		}
		fs::remove_dir_all(&bundle).map_err(at(&bundle))?;
	}
	let contents = bundle.join("Contents");
	let macos = contents.join("MacOS");
	fs::create_dir_all(&macos).map_err(at(&macos))?;
	let binary = macos.join(&exe_name);
	fs::copy(&exe, &binary).map_err(at(&binary))?;
	let plist = contents.join("Info.plist");
	let icon = app.icon.map(|_| exe_name.as_str());
	let text = stencil_platform::info_plist(app, associations, &exe_name, version, icon);
	fs::write(&plist, text).map_err(at(&plist))?;
	let pkg_info = contents.join("PkgInfo");
	fs::write(&pkg_info, "APPL????").map_err(at(&pkg_info))?;
	let icons: Vec<&PathBuf> = associations
		.file_types
		.iter()
		.filter_map(|kind| kind.icon.as_ref())
		.collect();
	if app.icon.is_some() || !icons.is_empty() {
		let resources = contents.join("Resources");
		fs::create_dir_all(&resources).map_err(at(&resources))?;
		if let Some(icon) = app.icon {
			let icns = resources.join(format!("{exe_name}.icns"));
			fs::write(&icns, icon.icns).map_err(at(&icns))?;
		}
		for icon in icons {
			let Some(name) = icon.file_name() else {
				let source = io::Error::new(io::ErrorKind::InvalidInput, "not a file");
				return Err(BundleError::Icon { path: icon.clone(), source });
			};
			fs::copy(icon, resources.join(name))
				.map_err(|source| BundleError::Icon { path: icon.clone(), source })?;
		}
	}
	Ok(bundle)
}
