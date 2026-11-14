//! Where an engine's readers find it: the link at [`Root::current`]
//! (`~/.o2/lib/abkit`) to `<root>/versions/<version>`, its target absolute.
//!
//! macOS and Linux: a symlink made at a temporary name beside it, renamed
//! over the old one, so a reader finds the old engine or the new one. On
//! Windows a directory junction ([`stencil_sys::fs::junction`], which needs
//! no privilege): junctions can't be renamed over one another, so the old
//! one is removed and the new one renamed in, and a reader may miss the path
//! for that instant, never finding a partial engine.
//!
//! Tern knows its link by where it points (into the root's `versions`), not
//! by its state. Something else at the path ([`Occupant`]):
//!
//! - a local build (its `VERSION` says `dev`), a link Tern didn't make (dead or
//!   alive: a build folder, another manager's root) or a file: left alone and
//!   reported; nothing is installed while it is there.
//! - another engine folder (omp's own, a release unpacked by hand): taken over
//!   once nothing runs from it (a running host finds its helpers through that
//!   very path), moved aside to `.abkit-<nonce>-retired` and the link put in
//!   its place; [`sweep`] deletes it once nothing runs from it. On Windows a
//!   folder something runs from can't be moved either: a later check tries
//!   again.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use super::Root;

/// What a local build's `VERSION` says.
const DEV: &str = "dev";

/// What holds an engine's link path when it isn't Tern's link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Occupant {
	/// A local build (its `VERSION` says `dev`): Tern leaves it.
	Dev,
	/// An engine folder Tern doesn't manage (omp's own, or a release
	/// unpacked by hand) of `version` (its `VERSION`, when it has one): Tern
	/// takes it over once nothing runs from it.
	Unmanaged {
		/// Its version.
		version: Option<String>,
	},
	/// A link Tern didn't make, to this path, or a file: Tern leaves it.
	Foreign(PathBuf),
}

impl Occupant {
	/// Whether Tern leaves it for good: it installs nothing while it's
	/// there.
	pub const fn held(&self) -> bool {
		!matches!(self, Self::Unmanaged { .. })
	}
}

/// The version an engine folder's `VERSION` names: its first line.
pub(super) fn version(dir: &Path) -> Option<String> {
	let text = fs::read_to_string(dir.join("VERSION")).ok()?;
	let line = text.lines().next()?.trim();
	(!line.is_empty()).then(|| line.to_owned())
}

/// Whether `path` is a link (on Windows a junction too).
fn is_link(path: &Path) -> bool {
	fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// Where the link at `link` points, made absolute.
fn target(link: &Path) -> Option<PathBuf> {
	let target = fs::read_link(link).ok()?;
	Some(match link.parent() {
		Some(dir) if target.is_relative() => dir.join(target),
		_ => target,
	})
}

/// Whether `path` is `within` or inside it, as written or once both are
/// resolved (a temporary folder's `/var` is `/private/var` on macOS).
fn inside(path: &Path, within: &Path) -> bool {
	dunce::simplified(path).starts_with(dunce::simplified(within))
		|| matches!(
			(dunce::canonicalize(path), dunce::canonicalize(within)),
			(Ok(path), Ok(within)) if path.starts_with(&within)
		)
}

/// Whether the link at `root`'s path is Tern's: it points into the root's
/// `versions`.
fn ours(root: &Root) -> bool {
	is_link(root.current()) && target(root.current()).is_some_and(|to| inside(&to, &root.versions()))
}

/// Whether `root`'s link points at `entry`, a version's folder.
pub(super) fn points_at(root: &Root, entry: &Path) -> bool {
	is_link(root.current())
		&& target(root.current()).is_some_and(|to| inside(&to, entry) && inside(entry, &to))
}

/// What holds `root`'s link path, unless it's nothing or Tern's link.
pub(super) fn occupant(root: &Root) -> Option<Occupant> {
	let link = root.current();
	let meta = fs::symlink_metadata(link).ok()?;
	if meta.file_type().is_symlink() {
		return (!ours(root)).then(|| Occupant::Foreign(target(link).unwrap_or_default()));
	}
	if !meta.is_dir() {
		return Some(Occupant::Foreign(link.to_path_buf()));
	}
	match version(link) {
		Some(version) if version == DEV => Some(Occupant::Dev),
		version => Some(Occupant::Unmanaged { version }),
	}
}

/// A name no other call of this process or another will pick.
fn nonce() -> String {
	let nanos = std::time::SystemTime::now()
		.duration_since(std::time::UNIX_EPOCH)
		.map_or_default(|d| d.as_nanos());
	format!("{:x}{nanos:x}", std::process::id())
}

/// The link's file name (`abkit`).
fn name(link: &Path) -> String {
	link
		.file_name()
		.map_or_default(|name| name.to_string_lossy().into_owned())
}

/// Points `root`'s link at `versions/<version>`: taking over an engine
/// folder there that nothing `running` says runs from, leaving whatever
/// else holds the path ([`Occupant::held`]) or a folder still in use.
///
/// # Errors
/// The link can't be made or put in place, or (macOS, Linux) the folder
/// there can't be moved aside.
pub(super) fn switch(
	root: &Root,
	version: &str,
	running: &dyn Fn(&Path) -> bool,
) -> io::Result<()> {
	let tool = root.tool.name;
	let link = root.current();
	match occupant(root) {
		Some(occupant) if occupant.held() => {
			tracing::info!(tool, ?occupant, "engine link path held; left alone");
			return Ok(());
		},
		Some(Occupant::Unmanaged { version: theirs }) => {
			if running(link) {
				tracing::info!(tool, ?theirs, "engine in use; taken over at a later check");
				return Ok(());
			}
			let aside = link.with_file_name(format!(".{}-{}-retired", name(link), nonce()));
			match fs::rename(link, &aside) {
				Ok(()) => tracing::info!(tool, ?theirs, aside = %aside.display(), "engine taken over"),
				// Something runs from it after all, Windows says.
				Err(error) if cfg!(windows) => {
					tracing::info!(tool, ?theirs, %error, "engine in use; taken over at a later check");
					return Ok(());
				},
				Err(error) => return Err(error),
			}
		},
		_ => {},
	}
	if let Some(dir) = link.parent() {
		fs::create_dir_all(dir)?;
	}
	place(link, &root.entry(version))
}

/// Makes `link` a symlink to `target`, renamed over the old one.
#[cfg(unix)]
fn place(link: &Path, target: &Path) -> io::Result<()> {
	let staged = link.with_file_name(format!(".{}-{}-link", name(link), nonce()));
	stencil_sys::fs::symlink(target, &staged, stencil_sys::fs::LinkTo::Dir)?;
	fs::rename(&staged, link).inspect_err(|_| {
		let _ = fs::remove_file(&staged);
	})
}

/// Makes `link` a junction to `target`: made beside it, the old junction
/// removed, the new one renamed in; a failed rename puts the old one back.
#[cfg(windows)]
fn place(link: &Path, target: &Path) -> io::Result<()> {
	let staged = link.with_file_name(format!(".{}-{}-link", name(link), nonce()));
	stencil_sys::fs::junction(target, &staged)?;
	let old = self::target(link);
	match fs::remove_dir(link) {
		Err(error) if error.kind() != io::ErrorKind::NotFound => {
			let _ = fs::remove_dir(&staged);
			return Err(error);
		},
		_ => {},
	}
	fs::rename(&staged, link).inspect_err(|_| {
		let _ = fs::remove_dir(&staged);
		if let Some(old) = &old {
			let _ = stencil_sys::fs::junction(old, link);
		}
	})
}

/// Removes the link `path` (on Windows a junction), never what it points at.
fn remove_link(path: &Path) -> io::Result<()> {
	if cfg!(windows) {
		fs::remove_dir(path)
	} else {
		fs::remove_file(path)
	}
}

/// Removes `root`'s link while it is Tern's; anything else there stays.
///
/// # Errors
/// The link couldn't be removed.
pub(super) fn unlink(root: &Root) -> io::Result<()> {
	if !ours(root) {
		return Ok(());
	}
	match remove_link(root.current()) {
		Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
		_ => {
			tracing::info!(tool = root.tool.name, "engine link removed");
			Ok(())
		},
	}
}

/// Deletes beside `root`'s link the engine folders a takeover retired once
/// nothing `running` says runs from them (each renamed first, so it goes
/// whole or not at all), and links a failed switch left.
pub(super) fn sweep(root: &Root, running: &dyn Fn(&Path) -> bool) {
	let link = root.current();
	let (Some(dir), prefix) = (link.parent(), format!(".{}-", name(link))) else {
		return;
	};
	let Ok(entries) = fs::read_dir(dir) else {
		return;
	};
	for entry in entries.flatten() {
		let file = entry.file_name().to_string_lossy().into_owned();
		let Some(rest) = file.strip_prefix(&prefix) else {
			continue;
		};
		let path = entry.path();
		let removed = if let Some(nonce) = rest.strip_suffix("-retired") {
			if running(&path) {
				continue;
			}
			let gone = path.with_file_name(format!("{prefix}{nonce}-gone"));
			fs::rename(&path, &gone).and_then(|()| fs::remove_dir_all(&gone))
		} else if rest.ends_with("-gone") {
			fs::remove_dir_all(&path)
		} else if rest.ends_with("-link") {
			remove_link(&path)
		} else {
			continue;
		};
		match removed {
			Ok(()) => {
				tracing::info!(tool = root.tool.name, path = %path.display(), "retired engine removed");
			},
			Err(error) => {
				tracing::debug!(
					tool = root.tool.name,
					path = %path.display(),
					error = %error,
					"cannot remove retired engine"
				);
			},
		}
	}
}
