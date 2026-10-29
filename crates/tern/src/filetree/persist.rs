//! What the Files pane remembers per root across restarts.
//!
//! Open folders,
//! the scroll anchor (the top row's path and offset) and the selection, in
//! `files.json` beside `settings.json`, most recently used 64 roots, keyed
//! by the host's identity and the root's path; and the tab it showed
//! ([`super::FilesTab`]). Writes are debounced
//! ([`FLUSH_AFTER`]) and atomic (temp file, then rename), off the UI
//! thread; headless sessions never read or write it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use web_time::{Instant, SystemTime, UNIX_EPOCH};

use super::FilesTab;

/// The file's name in the configuration directory.
#[cfg(not(target_arch = "wasm32"))]
const FILE: &str = "files.json";
/// Roots remembered.
const MAX_ROOTS: usize = 64;
/// Open folders remembered per root.
pub const MAX_OPEN: usize = 4096;
/// How long after a change the file is written.
const FLUSH_AFTER: std::time::Duration = std::time::Duration::from_secs(2);

/// One root's saved state.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
	/// Open folders (relative paths).
	#[serde(default)]
	pub open: Vec<String>,
	/// The top row's path and how far it is scrolled past (px).
	#[serde(default)]
	pub top:  Option<(String, f32)>,
	/// Selected paths.
	#[serde(default)]
	pub sel:  Vec<String>,
}

/// A saved root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
	/// `local`, or the remote host's identity.
	host:  String,
	/// The root's path.
	root:  String,
	/// Last used (seconds since the epoch).
	used:  u64,
	/// Its state.
	#[serde(flatten)]
	saved: Saved,
}

/// The file's contents.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Doc {
	/// Format version.
	v:     u32,
	/// Roots, most recently used first.
	roots: Vec<Entry>,
	/// The tab shown.
	#[serde(default)]
	tab:   FilesTab,
}

/// The loaded store.
#[derive(Debug, Default)]
pub struct Store {
	/// Where it lives (`None`: memory only).
	dir:     Option<PathBuf>,
	/// Loaded from disk yet.
	loaded:  bool,
	/// The contents.
	doc:     Doc,
	/// Unsaved changes since.
	dirty:   Option<Instant>,
	/// The headless trash sandbox.
	sandbox: Option<PathBuf>,
}

impl Store {
	/// A store in `dir` (`None`: kept in memory, headless).
	pub fn new(dir: Option<PathBuf>) -> Self {
		Self { dir, ..Self::default() }
	}

	/// Loads the file on first use (never before the pane first shows).
	#[cfg_attr(
		target_arch = "wasm32",
		expect(clippy::missing_const_for_fn, reason = "a browser tab has no file to load")
	)]
	fn load(&mut self) {
		if self.loaded {
			return;
		}
		self.loaded = true;
		#[cfg(not(target_arch = "wasm32"))]
		if let Some(dir) = &self.dir {
			let path = dir.join(FILE);
			let _span = tracing::debug_span!("filetree_state_load", path = %path.display()).entered();
			match std::fs::read(&path) {
				Ok(bytes) => match serde_json::from_slice::<Doc>(&bytes) {
					Ok(doc) => self.doc = doc,
					Err(error) => {
						tracing::warn!(path = %path.display(), error = %error,
							"cannot decode filetree state");
					},
				},
				Err(error) if error.kind() == std::io::ErrorKind::NotFound => {},
				Err(error) => {
					tracing::warn!(path = %path.display(), error = %error,
						"cannot load filetree state");
				},
			}
		}
	}

	/// Root `root`'s state on host `host`.
	pub fn get(&mut self, host: &str, root: &Path) -> Option<Saved> {
		self.load();
		let root = root.to_string_lossy();
		self
			.doc
			.roots
			.iter()
			.find(|e| e.host == host && e.root == root)
			.map(|e| e.saved.clone())
	}

	/// The tab the pane showed.
	pub fn tab(&mut self) -> FilesTab {
		self.load();
		self.doc.tab
	}

	/// Records the tab the pane shows.
	pub fn set_tab(&mut self, tab: FilesTab) {
		self.load();
		if self.doc.tab != tab {
			self.doc.tab = tab;
			self.dirty.get_or_insert_with(Instant::now);
		}
	}

	/// Records root `root`'s state on host `host` (most recent first).
	pub fn put(&mut self, host: &str, root: &Path, mut saved: Saved) {
		self.load();
		saved.open.truncate(MAX_OPEN);
		let root = root.to_string_lossy().into_owned();
		let at = self
			.doc
			.roots
			.iter()
			.position(|e| e.host == host && e.root == root);
		if let Some(i) = at {
			if self.doc.roots[i].saved == saved {
				return;
			}
			self.doc.roots.remove(i);
		}
		let used = SystemTime::now()
			.duration_since(UNIX_EPOCH)
			.map_or_default(|d| d.as_secs());
		self
			.doc
			.roots
			.insert(0, Entry { host: host.to_owned(), root, used, saved });
		self.doc.roots.truncate(MAX_ROOTS);
		self.dirty.get_or_insert_with(Instant::now);
	}

	/// Writes the file when a change is [`FLUSH_AFTER`] old (`now`: at once,
	/// quitting), on a thread unless quitting.
	pub fn flush_due(&mut self, now: bool) {
		let Some(since) = self.dirty else { return };
		if !now && since.elapsed() < FLUSH_AFTER {
			return;
		}
		self.dirty = None;
		let Some(dir) = self.dir.clone() else { return };
		self.doc.v = 1;
		let text = match serde_json::to_vec_pretty(&self.doc) {
			Ok(text) => text,
			Err(error) => {
				tracing::warn!(error = %error, "cannot encode filetree state");
				return;
			},
		};
		#[cfg(not(target_arch = "wasm32"))]
		{
			let write = move || {
				let _span = tracing::debug_span!("filetree_state_save", path = %dir.display(),
					bytes = text.len())
				.entered();
				if let Err(error) = std::fs::create_dir_all(&dir) {
					tracing::warn!(path = %dir.display(), error = %error,
						"cannot create filetree state directory");
				}
				let tmp = dir.join(format!("{FILE}.tmp"));
				match std::fs::write(&tmp, &text) {
					Ok(()) => {
						if let Err(error) = std::fs::rename(&tmp, dir.join(FILE)) {
							tracing::warn!(path = %dir.display(), error = %error,
								"cannot replace filetree state");
						}
					},
					Err(error) => {
						tracing::warn!(path = %tmp.display(), error = %error,
							"cannot write filetree state");
					},
				}
			};
			if now {
				write();
			} else if let Err(error) =
				stencil_thread::Builder::new("files-save", stencil_thread::Qos::Background).spawn(write)
			{
				tracing::warn!(error = %error, "cannot start filetree state writer");
			}
		}
		#[cfg(target_arch = "wasm32")]
		let _ = (dir, text);
	}

	/// When the next write is due.
	pub fn due(&self) -> Option<Instant> {
		self.dirty.map(|at| at + FLUSH_AFTER)
	}

	/// The headless trash sandbox (a directory in the temp dir, made once).
	pub fn sandbox(&mut self) -> PathBuf {
		self
			.sandbox
			.get_or_insert_with(|| {
				std::env::temp_dir().join(format!("tern-files-{}", std::process::id()))
			})
			.clone()
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn roots_round_trip_most_recent_first_and_capped() {
		let dir = tempfile::tempdir().unwrap();
		let mut store = Store::new(Some(dir.path().to_path_buf()));
		for i in 0..70 {
			let saved = Saved {
				open: vec![format!("d{i}")],
				top:  Some((String::from("a"), 3.0)),
				sel:  Vec::new(),
			};
			store.put("local", Path::new(&format!("/r{i}")), saved);
		}
		store.flush_due(true);
		let mut again = Store::new(Some(dir.path().to_path_buf()));
		assert_eq!(again.get("local", Path::new("/r69")).unwrap().open, ["d69"]);
		assert!(again.get("local", Path::new("/r0")).is_none());
		assert!(again.get("build-box", Path::new("/r69")).is_none());
	}
}
