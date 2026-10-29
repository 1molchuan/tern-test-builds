//! `<app> bundle`: packages a macOS executable as an app bundle
//! (`<Name>.app`) declaring the app's identity, icon, URL schemes and file
//! types ([`stencil_platform::info_plist`]), so Launch Services, the Dock
//! and notifications know it. Any host writes it: a Linux build of the app
//! packages its cross-compiled macOS executable.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use stencil_platform::{AppIdentity, Associations};

/// Why a bundle could not be written.
#[derive(Debug, thiserror::Error)]
pub enum BundleError {
	/// The executable to bundle has no file name.
	#[error("{} names no executable", .0.display())]
	Executable(PathBuf),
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
/// `Contents/MacOS/<exe>` copied from `exe`, `Contents/Info.plist`
/// declaring `associations` at `version`, `Contents/PkgInfo`, the app's
/// launch agents in `Contents/Library/LaunchAgents`
/// ([`stencil_platform::agent_plist`]), and the app icon (`<exe>.icns`
/// holding `icns`, when given) and the file types' document icons in
/// `Contents/Resources`. Returns the bundle's path.
///
/// # Errors
/// See [`BundleError`].
pub fn write(
	app: &AppIdentity,
	associations: &Associations,
	exe: &Path,
	icns: Option<&[u8]>,
	out: &Path,
	version: &str,
) -> Result<PathBuf, BundleError> {
	let exe_name = exe
		.file_name()
		.ok_or_else(|| BundleError::Executable(exe.to_owned()))?
		.to_string_lossy()
		.into_owned();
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
	fs::copy(exe, &binary).map_err(at(&binary))?;
	let plist = contents.join("Info.plist");
	let icon = icns.map(|_| exe_name.as_str());
	let text = stencil_platform::info_plist(app, associations, &exe_name, version, icon);
	fs::write(&plist, text).map_err(at(&plist))?;
	let pkg_info = contents.join("PkgInfo");
	fs::write(&pkg_info, "APPL????").map_err(at(&pkg_info))?;
	if !app.bundle.agents.is_empty() {
		let agents = contents.join("Library/LaunchAgents");
		fs::create_dir_all(&agents).map_err(at(&agents))?;
		for agent in app.bundle.agents {
			let path = agents.join(format!("{}.plist", agent.label(&app.id)));
			let text = stencil_platform::agent_plist(app, agent, &exe_name);
			fs::write(&path, text).map_err(at(&path))?;
		}
	}
	let icons: Vec<&PathBuf> = associations
		.file_types
		.iter()
		.filter_map(|kind| kind.icon.as_ref())
		.collect();
	if icns.is_some() || !icons.is_empty() {
		let resources = contents.join("Resources");
		fs::create_dir_all(&resources).map_err(at(&resources))?;
		if let Some(icns) = icns {
			let path = resources.join(format!("{exe_name}.icns"));
			fs::write(&path, icns).map_err(at(&path))?;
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
