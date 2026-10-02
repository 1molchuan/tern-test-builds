//! First run: putting a downloaded Tern where it can stay and update
//! itself.
//!
//! macOS: a bundle started from a disk image (or another read-only volume
//! under `/Volumes`), from App Translocation's read-only mirror of a
//! quarantined app, or from `~/Downloads` offers to move itself to
//! Applications ([`Relocation::current`]; `view::relocate` asks).
//! [`Relocation::run`] copies it with `ditto` beside its destination in
//! `/Applications` (`~/Applications` when that isn't writable), puts an
//! older Tern already there in the Trash (never anything else) and
//! renames the copy into place as [`BUNDLE`]; a bundle that was in
//! Downloads goes to the Trash after. [`open`] starts the moved copy.
//!
//! Linux: a packaged Tern (a baked commit, `assets/` beside the
//! executable) runs from wherever its tarball was extracted and
//! [`integrate`]s itself at each launch, off the UI thread: it registers
//! its desktop entry, icons and scheme handlers (what `tern register`
//! does) when the launcher's entry is missing or runs another executable,
//! and links `~/.local/bin/tern` to itself when nothing is there or only a
//! link to a path that is gone.
//!
//! Windows: the installer registers Tern's file types (`tern register`),
//! but updates replace the files in place without it, so a packaged Tern
//! [`integrate`]s at each launch, off the UI thread: registering again
//! changes nothing that is current and takes back what an older build
//! wrote and this one no longer does.

#[cfg(any(target_os = "macos", target_os = "linux", all(test, unix)))]
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux", test))]
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::{
	fs, io,
	process::{Command, Stdio},
};

/// The bundle's name in Applications.
#[cfg(target_os = "macos")]
pub const BUNDLE: &str = "Tern.app";

/// Why a bundle should move to Applications.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
	/// A disk image or another read-only volume under `/Volumes`.
	Volume,
	/// App Translocation's read-only mirror of a quarantined app that
	/// wasn't moved (its original stays where it is).
	Translocated,
	/// The Downloads folder: the original goes to the Trash once copied.
	Downloads,
}

/// A bundle that runs from somewhere it should leave.
#[cfg(target_os = "macos")]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Relocation {
	/// The `.app` bundle.
	pub bundle: PathBuf,
	/// Why it should move.
	pub origin: Origin,
}

#[cfg(target_os = "macos")]
impl Relocation {
	/// The running bundle, when it runs from a volume, translocated or from
	/// Downloads (and not from an Applications folder).
	pub fn current() -> Option<Self> {
		let exe = fs::canonicalize(std::env::current_exe().ok()?).ok()?;
		let bundle = bundle_of(&exe)?;
		let home = stencil_platform::user::home()?;
		let origin = origin(&bundle, &home, writable)?;
		Some(Self { bundle, origin })
	}

	/// Copies the bundle to `/Applications/Tern.app` (else
	/// `~/Applications/Tern.app`), replacing an older Tern there; the new
	/// bundle's path.
	///
	/// # Errors
	/// Something that isn't this app holds the name, or the copy or a
	/// rename failed (nothing changed then).
	pub fn run(&self) -> Result<PathBuf, String> {
		let _span = tracing::debug_span!("bundle_relocation").entered();
		let home = stencil_platform::user::home().ok_or("Tern can't find your home folder.")?;
		let dir = applications(Path::new("/Applications"), &home, writable)
			.map_err(|e| format!("Can't create {}: {e}", home.join("Applications").display()))?;
		let dest = dir.join(BUNDLE);
		let id = bundle_id(&self.bundle).ok_or("This Tern's bundle names no identifier.")?;
		let older = match occupant(&dest, &id, bundle_id) {
			Occupant::Free => false,
			Occupant::Older => true,
			Occupant::Other => {
				return Err(format!(
					"{} is another app or file. Move or rename it, then try again.",
					dest.display()
				));
			},
		};
		let staged = dir.join(format!(".{BUNDLE}.moving-{}", std::process::id()));
		if let Err(error) = ditto(&self.bundle, &staged) {
			let _ = fs::remove_dir_all(&staged);
			return Err(error);
		}
		if older && let Err(error) = set_aside(&dest) {
			let _ = fs::remove_dir_all(&staged);
			return Err(format!("Can't replace the Tern in {}: {error}", dir.display()));
		}
		if let Err(error) = stencil_platform::rename_new(&staged, &dest) {
			let _ = fs::remove_dir_all(&staged);
			return Err(format!("Can't move Tern into {}: {error}", dir.display()));
		}
		if self.origin == Origin::Downloads
			&& let Some(Err(error)) = stencil_platform::trash(std::slice::from_ref(&self.bundle)).pop()
		{
			tracing::warn!(path = %self.bundle.display(), error = %error, "cannot trash old bundle");
		}
		tracing::info!(path = %dest.display(), "bundle relocated");
		Ok(dest)
	}
}

/// Starts the bundle at `bundle` as a new instance.
///
/// # Errors
/// `open` failed.
#[cfg(target_os = "macos")]
pub fn open(bundle: &Path) -> Result<(), String> {
	let _span = tracing::debug_span!("bundle_open", path = %bundle.display()).entered();
	let status = Command::new("/usr/bin/open")
		.arg("-n")
		.arg(bundle)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.stderr(Stdio::null())
		.status()
		.map_err(|e| format!("Couldn't start {}: {e}", bundle.display()))?;
	tracing::debug!(program = "open", status = %status, "bundle launcher exited");
	if !status.success() {
		return Err(format!("Couldn't start {} ({status}).", bundle.display()));
	}
	Ok(())
}

/// The `.app` bundle enclosing `exe` (`…/X.app/Contents/MacOS/exe`).
#[cfg(target_os = "macos")]
fn bundle_of(exe: &Path) -> Option<PathBuf> {
	exe.parent()
		.filter(|p| p.ends_with("Contents/MacOS"))?
		.parent()?
		.parent()
		.filter(|b| b.extension().is_some_and(|e| e == "app"))
		.map(Path::to_path_buf)
}

/// Why `bundle` should move to Applications, if it should: `None` in an
/// Applications folder (`/Applications`, `home/Applications`) or anywhere
/// else the user put it. `writable` says whether a folder takes new
/// entries (a mounted disk image doesn't).
#[cfg(target_os = "macos")]
fn origin(bundle: &Path, home: &Path, writable: impl Fn(&Path) -> bool) -> Option<Origin> {
	if bundle.starts_with("/Applications") || bundle.starts_with(home.join("Applications")) {
		return None;
	}
	if bundle.to_string_lossy().contains("/AppTranslocation/") {
		return Some(Origin::Translocated);
	}
	if bundle.starts_with("/Volumes") && !bundle.parent().is_some_and(writable) {
		return Some(Origin::Volume);
	}
	bundle
		.starts_with(home.join("Downloads"))
		.then_some(Origin::Downloads)
}

/// The Applications folder a bundle moves to: `system` (`/Applications`)
/// when it takes new entries, else `home/Applications`, created.
///
/// # Errors
/// `home/Applications` can't be created.
#[cfg(target_os = "macos")]
fn applications(
	system: &Path,
	home: &Path,
	writable: impl Fn(&Path) -> bool,
) -> io::Result<PathBuf> {
	if writable(system) {
		return Ok(system.to_path_buf());
	}
	let dir = home.join("Applications");
	fs::create_dir_all(&dir)?;
	Ok(dir)
}

/// What holds a bundle's destination.
#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Occupant {
	/// Nothing.
	Free,
	/// A bundle of the same app (its `CFBundleIdentifier`): an older copy
	/// the move replaces.
	Older,
	/// Anything else, which the move leaves alone.
	Other,
}

/// What holds `dest`, for a bundle identified as `id`; `read_id` reads a
/// bundle's identifier.
#[cfg(target_os = "macos")]
fn occupant(dest: &Path, id: &str, read_id: impl Fn(&Path) -> Option<String>) -> Occupant {
	let Ok(meta) = dest.symlink_metadata() else {
		return Occupant::Free;
	};
	if meta.is_dir() && read_id(dest).as_deref() == Some(id) {
		Occupant::Older
	} else {
		Occupant::Other
	}
}

/// A bundle's `CFBundleIdentifier`, when its `Info.plist` names one.
#[cfg(target_os = "macos")]
fn bundle_id(bundle: &Path) -> Option<String> {
	let output = Command::new("/usr/bin/plutil")
		.args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"])
		.arg(bundle.join("Contents/Info.plist"))
		.stdin(Stdio::null())
		.stderr(Stdio::null())
		.output()
		.ok()?;
	let id = String::from_utf8(output.stdout).ok()?;
	let id = id.trim();
	(output.status.success() && !id.is_empty()).then(|| id.to_owned())
}

/// Copies bundle `from` to the new path `to` with `ditto` (symlinks, modes
/// and signature intact), without the quarantine flag: Gatekeeper would
/// otherwise translocate the moved copy again.
#[cfg(target_os = "macos")]
fn ditto(from: &Path, to: &Path) -> Result<(), String> {
	let _span = tracing::debug_span!("bundle_copy").entered();
	let output = Command::new("/usr/bin/ditto")
		.arg("--noqtn")
		.arg(from)
		.arg(to)
		.stdin(Stdio::null())
		.stdout(Stdio::null())
		.output()
		.map_err(|e| format!("Couldn't copy Tern: {e}"))?;
	tracing::debug!(program = "ditto", status = %output.status, "bundle copy exited");
	if output.status.success() {
		Ok(())
	} else {
		Err(format!("Couldn't copy Tern: {}", String::from_utf8_lossy(&output.stderr).trim()))
	}
}

/// Puts the older bundle at `path` in the Trash; where there is none,
/// renames it aside as `.<name>.old-<pid>` (the updater's name for what it
/// sets aside, which it deletes at its next start).
#[cfg(target_os = "macos")]
fn set_aside(path: &Path) -> io::Result<()> {
	if let Some(Ok(_)) = stencil_platform::trash(&[path.to_path_buf()]).pop() {
		return Ok(());
	}
	let name = path.file_name().unwrap_or_default().to_string_lossy();
	fs::rename(path, path.with_file_name(format!(".{name}.old-{}", std::process::id())))
}

/// Whether this user may create entries in `dir` (`access(2)`: false on a
/// read-only volume).
#[cfg(target_os = "macos")]
fn writable(dir: &Path) -> bool {
	use std::os::unix::ffi::OsStrExt as _;
	let Ok(path) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else {
		return false;
	};
	// SAFETY: `path` is a valid NUL-terminated string for the call.
	unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

/// Integrates a packaged Tern (a baked commit, `assets/` beside the
/// executable) with the desktop on a worker thread; failures are logged.
#[cfg(target_os = "linux")]
pub fn integrate() {
	let Ok(exe) = std::env::current_exe().and_then(std::fs::canonicalize) else {
		return;
	};
	let packaged =
		crate::commit().is_some() && exe.parent().is_some_and(|dir| dir.join("assets").is_dir());
	if !packaged {
		return;
	}
	let spawned = std::thread::Builder::new()
		.name(String::from("tern-integrate"))
		.spawn(move || {
			let _span = tracing::debug_span!("desktop_integration").entered();
			register(&exe);
			link(&exe);
			tracing::info!("desktop integration ended");
		});
	if let Err(error) = spawned {
		tracing::warn!(error = %error, "cannot start desktop integration");
	}
}

/// Brings a packaged Tern's (a baked commit) registration up to date on a
/// worker thread; failures are logged.
#[cfg(windows)]
pub fn integrate() {
	if crate::commit().is_none() {
		return;
	}
	let spawned = std::thread::Builder::new()
		.name(String::from("tern-integrate"))
		.spawn(|| {
			let _span = tracing::debug_span!("desktop_shell_integration").entered();
			let app = stencil_platform::app_identity();
			if let Err(error) =
				stencil_platform::register_associations(app, stencil_window::associations())
			{
				tracing::warn!(error = %error, "cannot register with the shell");
			}
			tracing::info!("shell integration ended");
		});
	if let Err(error) = spawned {
		tracing::warn!(error = %error, "cannot start shell integration");
	}
}

/// Registers the desktop entry, icons and scheme handlers when the
/// launcher's entry (`<app id>.desktop`) is missing or runs another
/// executable than `exe`.
#[cfg(target_os = "linux")]
fn register(exe: &Path) {
	let app = stencil_platform::app_identity();
	let Some(data) = stencil_platform::user::Env::current().data_home() else {
		return;
	};
	let entry = data
		.join("applications")
		.join(format!("{}.desktop", app.id));
	let current = std::fs::read_to_string(&entry)
		.ok()
		.and_then(|text| entry_exe(&text));
	if current.as_deref() == Some(exe) {
		return;
	}
	if let Err(error) = stencil_platform::register_associations(app, stencil_window::associations())
	{
		tracing::warn!(error = %error, "cannot register with the desktop");
	}
}

/// Links `~/.local/bin/tern` to `exe` as [`link_action`] says.
#[cfg(target_os = "linux")]
fn link(exe: &Path) {
	let Some(home) = stencil_platform::user::home() else {
		return;
	};
	let bin = home.join(".local/bin");
	let link = bin.join("tern");
	let result = match link_action(&link) {
		Link::Keep => Ok(()),
		Link::Create => {
			std::fs::create_dir_all(&bin).and_then(|()| std::os::unix::fs::symlink(exe, &link))
		},
		Link::Replace => {
			// A new link renamed over the dead one: never a moment without.
			let staged = bin.join(format!(".tern.link-{}", std::process::id()));
			let _ = std::fs::remove_file(&staged);
			std::os::unix::fs::symlink(exe, &staged).and_then(|()| std::fs::rename(&staged, &link))
		},
	};
	if let Err(error) = result {
		tracing::warn!(path = %link.display(), error = %error, "cannot link desktop executable");
	}
}

/// What to do with the command-line link to the executable.
#[cfg(any(target_os = "linux", all(test, unix)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Link {
	/// Nothing is there: link it.
	Create,
	/// A link to a path that is gone: replace it.
	Replace,
	/// A real file, a live link (to this Tern or anything else): leave it.
	Keep,
}

/// What to do at `link`, where the command-line link goes.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn link_action(link: &Path) -> Link {
	match link.symlink_metadata() {
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => Link::Create,
		Ok(meta) if meta.file_type().is_symlink() && std::fs::metadata(link).is_err() => {
			Link::Replace
		},
		_ => Link::Keep,
	}
}

/// The executable a desktop entry's `Exec` runs: its first argument,
/// unquoted and unescaped as the desktop entry specification says.
#[cfg(any(target_os = "linux", test))]
fn entry_exe(entry: &str) -> Option<PathBuf> {
	let exec = entry
		.lines()
		.find_map(|line| line.strip_prefix("Exec="))?
		.trim_start();
	let Some(quoted) = exec.strip_prefix('"') else {
		let program = exec.split_whitespace().next()?;
		return Some(PathBuf::from(program.replace("%%", "%")));
	};
	let mut program = String::new();
	let mut chars = quoted.chars();
	loop {
		match chars.next()? {
			'"' => break,
			'\\' => program.push(chars.next()?),
			'%' => {
				chars.next().filter(|c| *c == '%')?;
				program.push('%');
			},
			c => program.push(c),
		}
	}
	Some(PathBuf::from(program))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[cfg(target_os = "macos")]
	#[test]
	fn only_volumes_translocation_and_downloads_move() {
		let home = Path::new("/Users/me");
		let yes = |_: &Path| true;
		let no = |_: &Path| false;
		let at =
			|path: &str, writable: &dyn Fn(&Path) -> bool| origin(Path::new(path), home, writable);
		assert_eq!(at("/Volumes/Tern/Tern.app", &no), Some(Origin::Volume));
		// A writable volume is a disk the user keeps apps on.
		assert_eq!(at("/Volumes/Work/Tern.app", &yes), None);
		assert_eq!(
			at("/private/var/folders/x/T/AppTranslocation/ABC-123/d/Tern.app", &yes),
			Some(Origin::Translocated)
		);
		assert_eq!(at("/Users/me/Downloads/Tern.app", &yes), Some(Origin::Downloads));
		assert_eq!(at("/Users/me/Downloads/Tern 2/Tern.app", &yes), Some(Origin::Downloads));
		assert_eq!(at("/Applications/Tern.app", &no), None);
		assert_eq!(at("/Users/me/Applications/Tern.app", &yes), None);
		assert_eq!(at("/Users/me/Desktop/Tern.app", &yes), None);
		assert_eq!(at("/Users/me/DownloadsOld/Tern.app", &yes), None);
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn bundles_are_found_from_their_executable() {
		assert_eq!(
			bundle_of(Path::new("/Volumes/Tern/Tern.app/Contents/MacOS/tern")),
			Some(PathBuf::from("/Volumes/Tern/Tern.app"))
		);
		assert_eq!(bundle_of(Path::new("/work/target/release/tern")), None);
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn the_user_applications_folder_is_created_when_the_system_one_is_read_only() {
		let tmp = tempfile::tempdir().expect("tmp");
		let system = tmp.path().join("Applications");
		let home = tmp.path().join("home");
		fs::create_dir_all(&system).expect("system");
		assert_eq!(applications(&system, &home, |_| true).expect("system"), system);
		assert!(!home.join("Applications").exists());
		let user = applications(&system, &home, |_| false).expect("user");
		assert_eq!(user, home.join("Applications"));
		assert!(user.is_dir());
	}

	#[cfg(target_os = "macos")]
	#[test]
	fn only_an_older_copy_of_the_same_app_is_replaced() {
		let tmp = tempfile::tempdir().expect("tmp");
		let bundle = |name: &str, id: &str| {
			let path = tmp.path().join(name);
			fs::create_dir_all(path.join("Contents")).expect("bundle");
			let plist = format!(
				"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist \
				 version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>{id}</string></dict></\
				 plist>\n"
			);
			fs::write(path.join("Contents/Info.plist"), plist).expect("plist");
			path
		};
		let id = "so.stencil.tern";
		assert_eq!(occupant(&tmp.path().join("None.app"), id, bundle_id), Occupant::Free);
		assert_eq!(occupant(&bundle("Old.app", id), id, bundle_id), Occupant::Older);
		assert_eq!(occupant(&bundle("Else.app", "com.example.else"), id, bundle_id), Occupant::Other);
		let file = tmp.path().join("File.app");
		fs::write(&file, "not a bundle").expect("file");
		assert_eq!(occupant(&file, id, bundle_id), Occupant::Other);
		let empty = tmp.path().join("Empty.app");
		fs::create_dir(&empty).expect("empty");
		assert_eq!(occupant(&empty, id, bundle_id), Occupant::Other);
	}

	#[cfg(unix)]
	#[test]
	fn the_command_line_link_replaces_only_dead_links() {
		use std::os::unix::fs::symlink;
		let tmp = tempfile::tempdir().expect("tmp");
		let exe = tmp.path().join("tern/tern");
		std::fs::create_dir_all(exe.parent().expect("dir")).expect("dir");
		std::fs::write(&exe, "tern").expect("exe");
		let link = tmp.path().join("bin-tern");
		assert_eq!(link_action(&link), Link::Create);
		symlink(tmp.path().join("gone/tern"), &link).expect("dead link");
		assert_eq!(link_action(&link), Link::Replace);
		std::fs::remove_file(&link).expect("rm");
		let other = tmp.path().join("other-tern");
		std::fs::write(&other, "someone else's").expect("other");
		symlink(&other, &link).expect("live link");
		assert_eq!(link_action(&link), Link::Keep);
		std::fs::remove_file(&link).expect("rm");
		symlink(&exe, &link).expect("own link");
		assert_eq!(link_action(&link), Link::Keep);
		std::fs::remove_file(&link).expect("rm");
		std::fs::write(&link, "a real file").expect("file");
		assert_eq!(link_action(&link), Link::Keep);
	}

	#[test]
	fn desktop_entries_name_their_executable() {
		let entry = "[Desktop Entry]\nType=Application\nName=Tern\nExec=\"/home/me/tern \\\"x\\\" \
		             100%%/tern\" --open-file %f\n";
		assert_eq!(entry_exe(entry), Some(PathBuf::from("/home/me/tern \"x\" 100%/tern")));
		assert_eq!(entry_exe("Exec=/opt/tern/tern %u\n"), Some(PathBuf::from("/opt/tern/tern")));
		assert_eq!(entry_exe("[Desktop Entry]\nName=Tern\n"), None);
		assert_eq!(entry_exe("Exec=\"/unterminated\n"), None);
	}
}
