//! Moving an item to another Btrfs subvolume of the same mount, where the
//! kernel refuses a rename: copy it, then remove the original.
//!
//! The copy keeps contents (reflinked by the kernel where it can),
//! permissions, times and extended attributes; symbolic links, FIFOs and
//! sockets are made anew. It never enters another mount.

use std::{
	ffi::{CStr, CString},
	fs, io,
	os::unix::fs::{MetadataExt, PermissionsExt, lchown},
	path::Path,
};

use super::{c_path, mount_id, rename_new};
use crate::{
	fs::{open_no_follow, private_dirs, private_files},
	trash::occupied,
};

/// Why a move failed, which says where the item is now.
#[derive(Debug)]
pub enum MoveError {
	/// The original is whole and nothing was left at the destination.
	Unmoved(io::Error),
	/// The destination holds a complete copy, and part of the original is
	/// gone.
	Copied(io::Error),
}

impl MoveError {
	/// The error to report.
	pub fn into_error(self) -> io::Error {
		match self {
			Self::Unmoved(error) | Self::Copied(error) => error,
		}
	}
}

/// Moves `from` to `to` without replacing anything: a rename, or
/// [`relocate`] when the file system refuses it with `EXDEV`.
pub fn move_new(from: &Path, to: &Path) -> Result<(), MoveError> {
	match rename_new(from, to) {
		Err(error) if error.kind() == io::ErrorKind::CrossesDevices => relocate(from, to),
		other => other.map_err(MoveError::Unmoved),
	}
}

/// Moves `from` to the new path `to` by copying it and then removing it.
///
/// Refused with `EXDEV` for a mount point, and where the kernel reports no
/// mount IDs, as a mount inside `from` could not be told apart. Nothing moves
/// when permissions or a read-only subvolume would keep part of the original
/// from being removed.
pub fn relocate(from: &Path, to: &Path) -> Result<(), MoveError> {
	let unmoved = |errno| MoveError::Unmoved(io::Error::from_raw_os_error(errno));
	let Some(parent) = from.parent() else {
		return Err(unmoved(libc::EXDEV));
	};
	let Some(mount) = mount_id(from, false).filter(|&mount| mount_id(parent, true) == Some(mount))
	else {
		return Err(unmoved(libc::EXDEV));
	};
	fs::metadata(parent)
		.and_then(|folder| check_removable(parent, &folder, &fs::symlink_metadata(from)?, false))
		.map_err(MoveError::Unmoved)?;
	let mut made = false;
	if let Err(error) = copy(from, to, mount, &mut made) {
		if made {
			discard(to);
			return Err(MoveError::Unmoved(error));
		}
		return Err(MoveError::Unmoved(if error.kind() == io::ErrorKind::AlreadyExists {
			occupied(to)
		} else {
			error
		}));
	}
	let mut removed = false;
	remove_copied(from, to, mount, &mut removed).map_err(|error| {
		if removed {
			MoveError::Copied(io::Error::other(stencil_i18n::tr!(
				"trash.partly_removed",
				from = from.display().to_string(),
				to = to.display().to_string(),
				error = error.to_string(),
			)))
		} else {
			discard(to);
			MoveError::Unmoved(error)
		}
	})
}

/// Fails unless `path` itself is on `mount`.
fn same_mount(path: &Path, mount: u64) -> io::Result<()> {
	if mount_id(path, false) == Some(mount) {
		Ok(())
	} else {
		Err(io::Error::new(
			io::ErrorKind::CrossesDevices,
			stencil_i18n::tr!("trash.mount_inside", path = path.display().to_string()),
		))
	}
}

/// Fails where `entry` could not be removed from the folder `dir`, described
/// by `folder`. With `unlock`, the removal first makes a folder of this user
/// writable.
fn check_removable(
	dir: &Path,
	folder: &fs::Metadata,
	entry: &fs::Metadata,
	unlock: bool,
) -> io::Result<()> {
	let uid = crate::user::uid();
	let path = c_path(dir)?;
	// SAFETY: a NUL-terminated path that outlives the call.
	if unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } != 0 {
		let error = io::Error::last_os_error();
		if !unlock || folder.uid() != uid || error.raw_os_error() == Some(libc::EROFS) {
			return Err(error);
		}
	}
	// A sticky folder lets only root and the owners remove an entry.
	if folder.mode() & libc::S_ISVTX != 0 && ![0, folder.uid(), entry.uid()].contains(&uid) {
		return Err(io::Error::from_raw_os_error(libc::EPERM));
	}
	Ok(())
}

/// Copies `from`, which is on `mount`, to the new path `to`. Sets `made`
/// once `to` is ours.
fn copy(from: &Path, to: &Path, mount: u64, made: &mut bool) -> io::Result<()> {
	same_mount(from, mount)?;
	let meta = fs::symlink_metadata(from)?;
	let kind = meta.file_type();
	if kind.is_symlink() {
		std::os::unix::fs::symlink(fs::read_link(from)?, to)?;
		*made = true;
	} else if kind.is_dir() {
		private_dirs().create(to)?;
		*made = true;
		for entry in fs::read_dir(from)? {
			let entry = entry?;
			check_removable(from, &meta, &entry.metadata()?, true)?;
			let name = entry.file_name();
			copy(&from.join(&name), &to.join(&name), mount, &mut false)?;
		}
	} else if kind.is_file() {
		let mut source = open_no_follow(from, fs::OpenOptions::new().read(true))?;
		let mut target = private_files().write(true).create_new(true).open(to)?;
		*made = true;
		io::copy(&mut source, &mut target)?;
	} else {
		let path = c_path(to)?;
		// SAFETY: a NUL-terminated path that outlives the call.
		if unsafe { libc::mknod(path.as_ptr(), meta.mode(), meta.rdev()) } != 0 {
			return Err(io::Error::last_os_error());
		}
		*made = true;
	}
	// After a folder's entries, which change its times and need it writable.
	keep_metadata(from, to, &meta)
}

/// Gives `to` the owner, group, extended attributes, permissions and times of
/// `from`, described by `meta`.
fn keep_metadata(from: &Path, to: &Path, meta: &fs::Metadata) -> io::Result<()> {
	// Best effort: only root may give the owner, only a member the group.
	if lchown(to, Some(meta.uid()), Some(meta.gid())).is_err() {
		let _ = lchown(to, None, Some(meta.gid()));
	}
	let (source, target) = (c_path(from)?, c_path(to)?);
	copy_xattrs(&source, &target)?;
	if !meta.is_symlink() {
		let copied = fs::symlink_metadata(to)?;
		let mut mode = meta.mode() & 0o7777;
		// A copy that changed hands must not run as, or for, its new owner.
		if copied.uid() != meta.uid() {
			mode &= !libc::S_ISUID;
		}
		if copied.gid() != meta.gid() {
			mode &= !libc::S_ISGID;
		}
		fs::set_permissions(to, fs::Permissions::from_mode(mode))?;
	}
	let times = fs::FileTimes::new()
		.set_accessed(meta.accessed()?)
		.set_modified(meta.modified()?);
	fs::set_times_nofollow(to, times)
}

/// Copies the extended attributes (a POSIX ACL is one) of `from` to `to`,
/// following neither.
fn copy_xattrs(from: &CStr, to: &CStr) -> io::Result<()> {
	let names = match read_xattr(|buffer, len| {
		// SAFETY: a NUL-terminated path; `buffer` has room for `len` bytes.
		unsafe { libc::llistxattr(from.as_ptr(), buffer.cast(), len) }
	}) {
		Err(error) if error.raw_os_error() == Some(libc::ENOTSUP) => return Ok(()),
		names => names?,
	};
	for name in names.split(|&b| b == 0).filter(|name| !name.is_empty()) {
		let name = CString::new(name)?;
		let value = read_xattr(|buffer, len| {
			// SAFETY: NUL-terminated strings; `buffer` has room for `len` bytes.
			unsafe { libc::lgetxattr(from.as_ptr(), name.as_ptr(), buffer.cast(), len) }
		})?;
		// SAFETY: NUL-terminated strings and `value.len()` readable bytes.
		let done = unsafe {
			libc::lsetxattr(to.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0)
		};
		if done != 0 {
			let error = io::Error::last_os_error();
			// Security labels are the system's to assign.
			if !(name.to_bytes().starts_with(b"security.")
				&& error.kind() == io::ErrorKind::PermissionDenied)
			{
				return Err(error);
			}
			tracing::warn!(name = ?name, error = %error, "cannot keep a security attribute");
		}
	}
	Ok(())
}

/// The bytes an extended attribute call returns: asked for their count with
/// an empty buffer, then read.
fn read_xattr(call: impl Fn(*mut u8, usize) -> libc::ssize_t) -> io::Result<Vec<u8>> {
	let size = |done| usize::try_from(done).map_err(|_| io::Error::last_os_error());
	let mut bytes = vec![0; size(call(std::ptr::null_mut(), 0))?];
	if !bytes.is_empty() {
		let read = size(call(bytes.as_mut_ptr(), bytes.len()))?;
		bytes.truncate(read);
	}
	Ok(bytes)
}

/// Removes `from`, on `mount`, as far as `copy` holds it: an entry added or
/// changed since it was copied stays, and fails the removal. Sets `removed`
/// once anything is gone.
pub fn remove_copied(from: &Path, copy: &Path, mount: u64, removed: &mut bool) -> io::Result<()> {
	same_mount(from, mount)?;
	let meta = fs::symlink_metadata(from)?;
	if !meta.is_dir() {
		let copied = fs::symlink_metadata(copy)?;
		if (meta.len(), meta.mtime(), meta.mtime_nsec())
			!= (copied.len(), copied.mtime(), copied.mtime_nsec())
		{
			return Err(io::Error::other(stencil_i18n::tr!(
				"trash.changed",
				path = from.display().to_string(),
			)));
		}
		fs::remove_file(from)?;
		*removed = true;
		return Ok(());
	}
	// A read-only folder is opened up to be emptied.
	let unlocked = meta.mode() & 0o700 != 0o700
		&& fs::set_permissions(from, fs::Permissions::from_mode(meta.mode() | 0o700)).is_ok();
	let emptied = fs::read_dir(from).and_then(|entries| {
		for entry in entries {
			let name = entry?.file_name();
			let copied = copy.join(&name);
			if fs::symlink_metadata(&copied).is_ok() {
				remove_copied(&from.join(&name), &copied, mount, removed)?;
			}
		}
		fs::remove_dir(from)
	});
	match emptied {
		Ok(()) => *removed = true,
		Err(_) if unlocked => {
			if let Err(error) = fs::set_permissions(from, meta.permissions()) {
				tracing::warn!(path = %from.display(), error = %error, "cannot restore permissions");
			}
		},
		Err(_) => {},
	}
	emptied
}

/// Removes a copy this process made.
fn discard(copy: &Path) {
	let done = mount_id(copy, false)
		.ok_or_else(|| io::Error::from(io::ErrorKind::Unsupported))
		.and_then(|mount| remove_copied(copy, copy, mount, &mut false));
	if let Err(error) = done {
		tracing::warn!(path = %copy.display(), error = %error, "cannot remove the partial copy");
	}
}
