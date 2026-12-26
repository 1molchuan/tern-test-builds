//! Small JSON files under the chat's state directory that every chat of an
//! agent shares: read whole, and changed under a lock file, so that chats in
//! other panes never overwrite each other's changes.

use std::{
	fs, io,
	path::{Path, PathBuf},
};

use jiff::Timestamp;
use serde::{Serialize, de::DeserializeOwned};
use stencil_acp::registry;

/// Why a file couldn't be changed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
	/// The file is there but reading it failed, so it was left alone.
	#[error("{}", stencil_i18n::tr!("sessions.reading", path = path.display().to_string(), error = source.to_string()))]
	Read {
		/// The file.
		path:   PathBuf,
		/// What failed.
		source: io::Error,
	},
	/// Creating the directory or writing or renaming the file failed.
	#[error("{}", stencil_i18n::tr!("sessions.writing", path = path.display().to_string(), error = source.to_string()))]
	Io {
		/// The file or directory.
		path:   PathBuf,
		/// What failed.
		source: io::Error,
	},
	/// The content didn't serialize.
	#[error("{}", stencil_i18n::tr!("sessions.encoding", error = _0.to_string()))]
	Json(#[from] serde_json::Error),
}

/// `<state_dir>/<kind>/<agent>.json`.
pub fn file_path(state_dir: &Path, kind: &str, agent: &str) -> PathBuf {
	state_dir
		.join(kind)
		.join(format!("{}.json", file_name(agent)))
}

/// Agent id `agent` kept to file-name-safe characters.
pub fn file_name(agent: &str) -> String {
	agent
		.chars()
		.map(|c| {
			if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
				c
			} else {
				'_'
			}
		})
		.collect()
}

/// What `path` holds; the default when it is missing or unreadable.
pub fn read<T: DeserializeOwned + Default>(path: &Path) -> T {
	let bytes = match fs::read(path) {
		Ok(bytes) => bytes,
		Err(err) => {
			if err.kind() != io::ErrorKind::NotFound {
				tracing::warn!(%err, path = %path.display(), "reading a state file failed");
			}
			return T::default();
		},
	};
	serde_json::from_slice(&bytes).unwrap_or_else(|err| {
		tracing::warn!(%err, path = %path.display(), "a state file didn't parse");
		T::default()
	})
}

/// [`Error::Io`] about `path`.
fn failed(path: &Path) -> impl FnOnce(io::Error) -> Error {
	let path = path.to_path_buf();
	move |source| Error::Io { path, source }
}

/// Waits for `path`'s lock file, `path` with the extension `lock`, creating
/// its directory. Other chats wait until the returned file is dropped, and so
/// does a second call in the same thread: take it once.
pub fn lock(path: &Path) -> Result<fs::File, Error> {
	if let Some(dir) = path.parent() {
		fs::create_dir_all(dir).map_err(failed(dir))?;
	}
	let path = path.with_extension("lock");
	let lock = fs::OpenOptions::new()
		.create(true)
		.truncate(false)
		.write(true)
		.open(&path)
		.map_err(failed(&path))?;
	lock.lock().map_err(failed(&path))?;
	Ok(lock)
}

/// The bytes of `path`; `None` only when there is no such file. Anything else
/// is an error, so that nobody replaces a file they couldn't read.
pub fn bytes(path: &Path) -> Result<Option<Vec<u8>>, Error> {
	match fs::read(path) {
		Ok(bytes) => Ok(Some(bytes)),
		Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
		Err(source) => Err(Error::Read { path: path.to_path_buf(), source }),
	}
}

/// Copies `path`, which holds something that doesn't parse, to
/// `<name>.<ms>.bad` beside it before it is replaced.
pub fn keep_bad(path: &Path) -> Result<(), Error> {
	let copy = path.with_added_extension(format!("{}.bad", Timestamp::now().as_millisecond()));
	let damaged = fs::read(path).map_err(failed(path))?;
	registry::write_atomic(&copy, &damaged).map_err(failed(&copy))?;
	tracing::warn!(path = %path.display(), copy = %copy.display(), "a state file didn't parse; kept a copy");
	Ok(())
}

/// Holding `path`'s [`lock`], reads it, applies `apply` and, when that says it
/// changed something, replaces the file. What it holds now. A missing file is
/// the default; one that can't be read is an error and stays as it is; one
/// that doesn't parse is the default too, and is [kept](keep_bad) when
/// replaced.
pub fn update<T: Serialize + DeserializeOwned + Default>(
	path: &Path,
	apply: impl FnOnce(&mut T) -> bool,
) -> Result<T, Error> {
	let _lock = lock(path)?;
	let (mut value, bad) = match bytes(path)? {
		None => (T::default(), false),
		Some(bytes) => serde_json::from_slice(&bytes)
			.map_or_else(|_| (T::default(), true), |value| (value, false)),
	};
	if apply(&mut value) {
		let bytes = serde_json::to_vec_pretty(&value)?;
		if bad {
			keep_bad(path)?;
		}
		registry::write_atomic(path, &bytes).map_err(failed(path))?;
	}
	Ok(value)
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use super::*;

	type Names = BTreeMap<String, String>;

	fn name(names: &mut Names) -> bool {
		names.insert("b".into(), "new".into());
		true
	}

	#[test]
	fn a_file_that_does_not_parse_is_kept_when_replaced() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("claude.json");
		let damaged = r#"{"a":"mine","c":7}"#;
		fs::write(&path, damaged).unwrap();

		update(&path, |_: &mut Names| false).unwrap();
		assert_eq!(fs::read_to_string(&path).unwrap(), damaged);

		update(&path, name).unwrap();
		assert_eq!(read::<Names>(&path)["b"], "new");
		let kept: Vec<_> = fs::read_dir(dir.path())
			.unwrap()
			.map(|entry| entry.unwrap().path())
			.filter(|path| path.extension().is_some_and(|ext| ext == "bad"))
			.collect();
		assert_eq!(kept.len(), 1);
		assert_eq!(fs::read_to_string(&kept[0]).unwrap(), damaged);
	}

	#[cfg(unix)]
	#[test]
	fn a_file_that_cannot_be_read_is_left_alone() {
		let dir = tempfile::tempdir().unwrap();
		let path = dir.path().join("claude.json");
		// A link to itself fails to open for every user, root too.
		std::os::unix::fs::symlink(&path, &path).unwrap();
		assert!(matches!(update(&path, name), Err(Error::Read { .. })));
		assert!(path.is_symlink());
	}
}
