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

mod macho;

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
/// `Contents/Resources`. An app whose `exe` is a loader of its code (Tern's
/// `tern-loader`) gives that code as `library`, copied to
/// `Contents/Frameworks/lib<exe>.dylib`, where the loader looks. An app with
/// a helper ([`stencil_platform::MacBundle::helper`]) gets it as well
/// ([`stencil_platform::helper_bundle`]): its own copy of `exe` (code
/// signing takes no link for a bundle's executable; a loader loads the
/// app's library) with UUIDs of its own ([`macho::reidentify`]),
/// `Info.plist` ([`stencil_platform::helper_plist`]), `PkgInfo` and app
/// icon. Returns the bundle's path.
///
/// # Errors
/// See [`BundleError`].
pub fn write(
	app: &AppIdentity,
	associations: &Associations,
	exe: &Path,
	library: Option<&Path>,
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
	let icon = icns.map(|_| exe_name.as_str());
	let text = stencil_platform::info_plist(app, associations, &exe_name, version, icon);
	write_app(&contents, exe, &exe_name, &text)?;
	if let Some(library) = library {
		let frameworks = contents.join("Frameworks");
		fs::create_dir_all(&frameworks).map_err(at(&frameworks))?;
		let path = frameworks.join(format!("lib{exe_name}.dylib"));
		fs::copy(library, &path).map_err(at(&path))?;
	}
	if let (Some(path), Some(text)) = (
		stencil_platform::helper_bundle(app),
		stencil_platform::helper_plist(app, &exe_name, version, icon),
	) {
		let helper = bundle.join(&path).join("Contents");
		write_app(&helper, exe, &exe_name, &text)?;
		reidentify(&helper.join("MacOS").join(&exe_name), &format!("{}/{path}", app.id))?;
		if let Some(icns) = icns {
			let resources = helper.join("Resources");
			fs::create_dir_all(&resources).map_err(at(&resources))?;
			let path = resources.join(format!("{exe_name}.icns"));
			fs::write(&path, icns).map_err(at(&path))?;
		}
	}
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

/// Gives the executable at `binary` UUIDs of its own, derived from its own
/// and `salt` ([`macho::reidentify`]); a file that is no Mach-O stays.
fn reidentify(binary: &Path, salt: &str) -> Result<(), BundleError> {
	let mut bytes = fs::read(binary).map_err(at(binary))?;
	if macho::reidentify(&mut bytes, salt) > 0 {
		fs::write(binary, &bytes).map_err(at(binary))?;
	}
	Ok(())
}

/// Writes an app bundle's `contents` (its `Contents` folder):
/// `MacOS/<exe_name>` copied from `exe`, `Info.plist` holding `info` and
/// `PkgInfo`.
fn write_app(contents: &Path, exe: &Path, exe_name: &str, info: &str) -> Result<(), BundleError> {
	let macos = contents.join("MacOS");
	fs::create_dir_all(&macos).map_err(at(&macos))?;
	let binary = macos.join(exe_name);
	fs::copy(exe, &binary).map_err(at(&binary))?;
	let plist = contents.join("Info.plist");
	fs::write(&plist, info).map_err(at(&plist))?;
	let pkg_info = contents.join("PkgInfo");
	fs::write(&pkg_info, "APPL????").map_err(at(&pkg_info))?;
	Ok(())
}

#[cfg(test)]
mod tests {
	use std::fs;

	use stencil_platform::{Agent, AppIdentity, Associations, BundleConfig, MacBundle};

	#[test]
	fn the_helper_app_runs_a_copy_of_the_loader_beside_the_library_and_agents_run_the_app() {
		const AGENTS: &[Agent] =
			&[Agent::new("daemon", &["daemon"]), Agent::login("login", &["daemon", "--login"])];
		let app = AppIdentity {
			id:     "so.stencil.example".into(),
			name:   "Example".into(),
			icon:   None,
			bundle: BundleConfig {
				agents: AGENTS,
				mac: MacBundle { helper: Some("Tray"), ..MacBundle::DEFAULT },
				..BundleConfig::DEFAULT
			},
		};
		let root = tempfile::tempdir().expect("a temporary folder");
		let exe = root.path().join("example");
		fs::write(&exe, "the loader").expect("the executable");
		let library = root.path().join("libexample_code.dylib");
		fs::write(&library, "the code").expect("the library");
		let out = root.path().join("out");
		let associations = Associations::default();
		let bundle =
			super::write(&app, &associations, &exe, Some(&library), Some(b"icon"), &out, "1.2")
				.expect("the bundle is written");
		let read = |path: &str| fs::read_to_string(bundle.join(path)).expect(path);
		let helper = "Contents/Helpers/Example Tray.app/Contents";
		assert_eq!(read(&format!("{helper}/MacOS/example")), "the loader");
		assert_eq!(read("Contents/Frameworks/libexample.dylib"), "the code");
		assert!(!bundle.join(helper).join("Frameworks").exists(), "one copy of the code");
		assert_eq!(read(&format!("{helper}/Resources/example.icns")), "icon");
		assert_eq!(read(&format!("{helper}/PkgInfo")), "APPL????");
		let info = read(&format!("{helper}/Info.plist"));
		assert!(info.contains("<string>so.stencil.example.tray</string>"), "{info}");
		assert!(info.contains("<key>LSBackgroundOnly</key>"), "{info}");
		let daemon = read("Contents/Library/LaunchAgents/so.stencil.example.daemon.plist");
		assert!(daemon.contains("<string>Contents/MacOS/example</string>"), "{daemon}");
		let login = read("Contents/Library/LaunchAgents/so.stencil.example.login.plist");
		assert!(login.contains("<string>Contents/MacOS/example</string>"), "{login}");
		assert_eq!(read("Contents/MacOS/example"), "the loader");
		assert!(read("Contents/Info.plist").contains("<string>so.stencil.example</string>"));
	}
}
