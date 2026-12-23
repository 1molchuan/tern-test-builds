//! Where Clawdi keeps its files and how it reads and writes them.

use std::{
	io,
	marker::PhantomData,
	path::{Path, PathBuf},
};

use serde::{Serialize, de::DeserializeOwned};

/// Why a store could not be written.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
	/// Creating, writing or renaming a file failed.
	#[error("{}", .action.message(.path, .source))]
	Io {
		/// What was attempted.
		action: StoreAction,
		/// The file or directory.
		path:   PathBuf,
		/// The underlying error.
		source: io::Error,
	},
	/// The value did not serialize.
	#[error("{}", stencil_i18n::tr!("store.encode", error = .0.to_string()))]
	Encode(#[from] serde_json::Error),
}

/// The file operation that failed.
#[derive(Clone, Copy, Debug)]
pub enum StoreAction {
	/// Creating the data directory.
	Create,
	/// Writing a temporary file.
	Write,
	/// Replacing a file atomically.
	Replace,
}

impl StoreAction {
	/// Formats the whole diagnostic so translations can reorder the path and
	/// error.
	fn message(self, path: &Path, error: &io::Error) -> String {
		let key = match self {
			Self::Create => "store.create",
			Self::Write => "store.write",
			Self::Replace => "store.replace",
		};
		stencil_i18n::tr!(key, path = path.display().to_string(), error = error.to_string())
	}
}

/// The files in Clawdi's data directory (`clawdi/` in Tern's configuration
/// directory).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppPaths {
	/// The data directory.
	pub base:           PathBuf,
	/// `settings.json`.
	pub settings:       PathBuf,
	/// `pattern.json`.
	pub pattern:        PathBuf,
	/// `custom-presets.json`.
	pub custom_presets: PathBuf,
}

impl AppPaths {
	/// The paths under `base`, creating it.
	pub fn at(base: PathBuf) -> Result<Self, StoreError> {
		create_dir(&base)?;
		Ok(Self {
			settings: base.join("settings.json"),
			pattern: base.join("pattern.json"),
			custom_presets: base.join("custom-presets.json"),
			base,
		})
	}
}

/// One JSON file holding a `T`: pretty-printed with sorted keys, replaced
/// atomically on save, and read back leniently (a missing or unreadable file
/// yields the caller's default).
#[derive(Clone, Debug)]
pub struct JsonFileStore<T> {
	/// The file.
	path: PathBuf,
	/// The stored type.
	_ty:  PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned> JsonFileStore<T> {
	/// The store at `path`.
	pub fn new(path: impl Into<PathBuf>) -> Self {
		Self { path: path.into(), _ty: PhantomData }
	}

	/// The file.
	pub fn path(&self) -> &Path {
		&self.path
	}

	/// The stored value, `default()` when the file is missing or does not
	/// decode.
	pub fn load(&self, default: impl FnOnce() -> T) -> T {
		let bytes = match std::fs::read(&self.path) {
			Ok(bytes) => bytes,
			Err(err) => {
				if err.kind() != io::ErrorKind::NotFound {
					tracing::warn!(path = %self.path.display(), %err, "read store");
				}
				return default();
			},
		};
		match serde_json::from_slice(&bytes) {
			Ok(value) => value,
			Err(err) => {
				tracing::warn!(path = %self.path.display(), %err, "decode store");
				default()
			},
		}
	}

	/// Writes `value` to `<file>.tmp` and renames it over the file, creating
	/// the directory first.
	pub fn save(&self, value: &T) -> Result<(), StoreError> {
		let mut json = serde_json::to_value(value)?;
		json.sort_all_objects();
		let mut bytes = serde_json::to_vec_pretty(&json)?;
		bytes.push(b'\n');
		write_atomic(&self.path, &bytes)
	}
}

/// Writes `bytes` to `<path>.tmp` and renames it over `path`, creating the
/// directory first, so readers never see a half-written file.
///
/// # Errors
/// Creating the directory, writing or renaming failed.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
	if let Some(dir) = path.parent() {
		create_dir(dir)?;
	}
	let tmp = path.with_added_extension("tmp");
	std::fs::write(&tmp, bytes).map_err(|source| StoreError::Io {
		action: StoreAction::Write,
		path: tmp.clone(),
		source,
	})?;
	std::fs::rename(&tmp, path).map_err(|source| StoreError::Io {
		action: StoreAction::Replace,
		path: path.to_path_buf(),
		source,
	})
}

/// Creates `dir` and its parents.
fn create_dir(dir: &Path) -> Result<(), StoreError> {
	std::fs::create_dir_all(dir).map_err(|source| StoreError::Io {
		action: StoreAction::Create,
		path: dir.to_path_buf(),
		source,
	})
}

#[cfg(test)]
mod tests {
	use std::collections::BTreeMap;

	use super::*;

	#[test]
	fn saves_sorted_pretty_and_loads_leniently() {
		let dir = tempfile::tempdir().unwrap();
		let store = JsonFileStore::<serde_json::Value>::new(dir.path().join("nested/s.json"));
		assert_eq!(store.load(|| serde_json::json!("default")), "default");

		store
			.save(&serde_json::json!({"b": 1, "a": {"d": 2, "c": 3}}))
			.unwrap();
		let text = std::fs::read_to_string(store.path()).unwrap();
		assert_eq!(text, "{\n  \"a\": {\n    \"c\": 3,\n    \"d\": 2\n  },\n  \"b\": 1\n}\n");
		assert!(!dir.path().join("nested/s.json.tmp").exists());

		std::fs::write(store.path(), "{not json").unwrap();
		let typed = JsonFileStore::<BTreeMap<String, u8>>::new(store.path());
		assert!(typed.load(BTreeMap::new).is_empty());
	}
}
