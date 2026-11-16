//! The app's helper ([`MacBundle::helper`](crate::MacBundle::helper)): a
//! background app inside its macOS bundle, at
//! [`helper_bundle`](crate::helper_bundle), that runs a copy of the app's
//! executable for a long-lived process Launch Services must not take for
//! the app (Tern's menu bar extra).
//!
//! [`helper_program`] finds that copy for the app's executable, and
//! [`app_program`] the app's executable for that copy: a process of the
//! helper starts the app's own processes (its agents, its windows) as the
//! app.

use std::path::{Path, PathBuf};

use crate::AppIdentity;

/// The copy of `exe` in `app`'s helper when `exe` is a macOS bundle's
/// executable (`<App>.app/Contents/MacOS/<exe>`) and the bundle carries
/// it; else `exe` (another system, a development build, an older bundle).
pub fn helper_program(app: &AppIdentity, exe: &Path) -> PathBuf {
	if let Some(helper) = crate::helper_bundle(app)
		&& let Some(name) = exe.file_name()
		&& let Some(bundle) = exe
			.parent()
			.filter(|dir| dir.ends_with("Contents/MacOS"))
			.and_then(Path::parent)
			.and_then(Path::parent)
	{
		let program = bundle.join(helper).join("Contents/MacOS").join(name);
		if program.is_file() {
			return program;
		}
	}
	exe.to_owned()
}

/// The app's own executable for `exe`: the enclosing bundle's
/// `Contents/MacOS/<exe>` when `exe` is the copy in `app`'s helper
/// ([`helper_program`]), else `exe`.
pub fn app_program(app: &AppIdentity, exe: &Path) -> PathBuf {
	if let Some(helper) = crate::helper_bundle(app)
		&& let Some(name) = exe.file_name()
		&& let Some(dir) = exe.parent()
	{
		let within = Path::new(&helper).join("Contents/MacOS");
		if dir.ends_with(&within)
			&& let Some(bundle) = dir.ancestors().nth(within.components().count())
		{
			let program = bundle.join("Contents/MacOS").join(name);
			if program.is_file() {
				return program;
			}
		}
	}
	exe.to_owned()
}

#[cfg(test)]
mod tests {
	use std::fs;

	use super::{app_program, helper_program};
	use crate::{AppIdentity, BundleConfig, MacBundle};

	fn app(helper: Option<&'static str>) -> AppIdentity {
		AppIdentity {
			id:     "so.stencil.example".into(),
			name:   "Example".into(),
			icon:   None,
			bundle: BundleConfig {
				mac: MacBundle { helper, ..MacBundle::DEFAULT },
				..BundleConfig::DEFAULT
			},
		}
	}

	#[test]
	fn the_app_and_its_helper_map_to_each_others_copy_of_the_executable() {
		let root = tempfile::tempdir().expect("a temporary folder");
		let macos = root.path().join("Example.app/Contents/MacOS");
		fs::create_dir_all(&macos).expect("the bundle's folder");
		let exe = macos.join("example");
		fs::write(&exe, "").expect("the executable");
		let tray = app(Some("Tray"));
		// An older bundle carries no helper.
		assert_eq!(helper_program(&tray, &exe), exe);
		let helper = root
			.path()
			.join("Example.app/Contents/Helpers/Example Tray.app/Contents/MacOS");
		fs::create_dir_all(&helper).expect("the helper's folder");
		let copy = helper.join("example");
		fs::write(&copy, "").expect("the helper's executable");
		assert_eq!(helper_program(&tray, &exe), copy);
		assert_eq!(app_program(&tray, &copy), exe);
		// Each is its own program already.
		assert_eq!(helper_program(&tray, &copy), copy);
		assert_eq!(app_program(&tray, &exe), exe);
		// An app without a helper runs its executable everywhere.
		let plain = app(None);
		assert_eq!(helper_program(&plain, &exe), exe);
		assert_eq!(app_program(&plain, &copy), copy);
		// Outside a bundle, as a development build runs.
		let bare = root.path().join("example");
		assert_eq!(helper_program(&tray, &bare), bare);
		assert_eq!(app_program(&tray, &bare), bare);
	}
}
