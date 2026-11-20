//! The non-text sides of a change, and stored files read for a viewer.
//!
//! Media and binaries carry their bytes (Tern's media viewer classifies and
//! shows them: images, SVG, 3D models, PDF, audio, video), Git LFS pointers
//! resolve from the local object store, and files too large to diff stay
//! placeholders, each as an explicit [`Side`] the diff surface can show.
//!
//! [`load`] runs on the worker for a [`DiffRequest`] whose diff is binary,
//! names an image or carries an LFS pointer; [`sizes_exceed`] is the guard
//! that keeps oversized files out of `git diff` altogether. [`blob`] reads
//! one stored version of a file (`<rev>:<path>`) for a viewer
//! ([`crate::worker::Job::Blob`]): a media node naming a revision, a 3D
//! model's sibling files at its revision.

use std::{
	fs,
	path::{Path, PathBuf},
	sync::Arc,
};

use stencil_image::Format;

use crate::model::Scope;
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
use crate::{
	GitError, Repo,
	diff::{EMPTY_TREE, first_parent},
	model::DiffRequest,
};

/// Files larger than this show a placeholder instead of a diff.
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// The largest stored file [`blob`] reads: the media viewer's full tier.
pub const MAX_BLOB_BYTES: u64 = 64 * 1024 * 1024;
/// The largest canonical Git LFS pointer.
const LFS_POINTER_MAX_BYTES: usize = 1024;
/// The first line of every LFS pointer.
const LFS_VERSION: &str = "version https://git-lfs.github.com/spec/v1";
/// Leading bytes scanned for a NUL (binary) or an `<svg` tag.
const SNIFF_BYTES: usize = 8000;

/// A parsed Git LFS pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LfsPointer {
	/// The object's SHA-256, 64 lowercase hex digits.
	pub oid:  String,
	/// The object's size in bytes.
	pub size: u64,
}

/// One side of a change that is not plain diffable text (or is, beside a
/// side that is not).
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "crate::wire::SideWire")]
pub enum Side {
	/// The file does not exist on this side.
	Empty,
	/// Diffable text of `size` bytes (an LFS object when `lfs` is set).
	Text {
		/// Bytes.
		size: u64,
		/// The LFS object id it was resolved from.
		lfs:  Option<String>,
	},
	/// Content shown as media, not diffed as text: an image or SVG drawing
	/// (by its content, or an SVG by its name) or anything binary, with its
	/// bytes for the viewer to classify and show (`Binary` on the wire, as
	/// older builds name it; empty bytes when an older host sent only the
	/// size).
	#[serde(rename = "Binary")]
	Media {
		/// Bytes.
		size:  u64,
		/// The LFS object id it was resolved from.
		lfs:   Option<String>,
		/// The file (shared with the viewer without a copy).
		#[serde(default, with = "crate::wire::bytes")]
		bytes: Arc<[u8]>,
	},
	/// Larger than [`MAX_FILE_BYTES`]: not read.
	TooLarge {
		/// Bytes.
		size: u64,
		/// The LFS object id (for a too-large LFS object).
		lfs:  Option<String>,
	},
	/// An LFS pointer whose object is not in the local store (not fetched,
	/// or its size does not match).
	LfsMissing {
		/// The object id.
		oid:  String,
		/// The size the pointer records.
		size: u64,
	},
}

impl std::fmt::Debug for Side {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Empty => f.write_str("Empty"),
			Self::Text { size, lfs } => f
				.debug_struct("Text")
				.field("size", size)
				.field("lfs", lfs)
				.finish(),
			Self::Media { size, lfs, .. } => f
				.debug_struct("Media")
				.field("size", size)
				.field("lfs", lfs)
				.finish_non_exhaustive(),
			Self::TooLarge { size, lfs } => f
				.debug_struct("TooLarge")
				.field("size", size)
				.field("lfs", lfs)
				.finish(),
			Self::LfsMissing { oid, size } => f
				.debug_struct("LfsMissing")
				.field("oid", oid)
				.field("size", size)
				.finish(),
		}
	}
}

impl Side {
	/// Whether this side can take part in a text diff.
	pub const fn is_text(&self) -> bool {
		matches!(self, Self::Empty | Self::Text { .. })
	}

	/// The LFS object id behind this side, if any.
	pub fn lfs_oid(&self) -> Option<&str> {
		match self {
			Self::Text { lfs, .. } | Self::Media { lfs, .. } | Self::TooLarge { lfs, .. } => {
				lfs.as_deref()
			},
			Self::LfsMissing { oid, .. } => Some(oid),
			Self::Empty => None,
		}
	}
}

/// Both sides of a media or binary change.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Assets {
	/// The old side.
	pub old: Side,
	/// The new side.
	pub new: Side,
}

impl Assets {
	/// Whether both sides are text (nothing to preview).
	pub const fn is_text(&self) -> bool {
		self.old.is_text() && self.new.is_text()
	}
}

/// One stored version of a file, read for a viewer ([`blob`]).
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Blob {
	/// Its bytes (an LFS pointer already resolved from the local store).
	Bytes {
		/// The file (shared with the viewer without a copy).
		#[serde(with = "crate::wire::bytes")]
		bytes: Arc<[u8]>,
		/// The LFS object id it was resolved from.
		lfs:   Option<String>,
	},
	/// No such object (`<rev>:<path>` does not exist).
	Missing,
	/// Larger than [`MAX_BLOB_BYTES`]: not read.
	TooLarge {
		/// Bytes.
		size: u64,
	},
	/// An LFS pointer whose object is not in the local store (not fetched,
	/// or its size does not match).
	LfsMissing {
		/// The object id.
		oid:  String,
		/// The size the pointer records.
		size: u64,
	},
	/// Git failed (its message).
	Failed(String),
}

impl std::fmt::Debug for Blob {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Bytes { bytes, lfs } => f
				.debug_struct("Bytes")
				.field("len", &bytes.len())
				.field("lfs", lfs)
				.finish(),
			Self::Missing => f.write_str("Missing"),
			Self::TooLarge { size } => f.debug_struct("TooLarge").field("size", size).finish(),
			Self::LfsMissing { oid, size } => f
				.debug_struct("LfsMissing")
				.field("oid", oid)
				.field("size", size)
				.finish(),
			Self::Failed(error) => f.debug_tuple("Failed").field(error).finish(),
		}
	}
}

/// The revision a side of a change under `scope` is stored at.
///
/// Returns git's `<rev>:<path>` revision (`None`: the worktree). The old side
/// of a commit or range is its first parent (`<id>^`), a comparison's its
/// base, the index is `:0`.
/// Viewers read a side's sibling files (a 3D model's textures) from the same
/// place.
pub fn side_rev(scope: &Scope, new: bool) -> Option<String> {
	Some(match (scope, new) {
		(Scope::Commit(id), false) => format!("{id}^"),
		(Scope::Commit(id), true) => id.clone(),
		(Scope::Range { oldest, .. }, false) => format!("{oldest}^"),
		(Scope::Range { newest, .. }, true) => newest.clone(),
		(Scope::Compare { base, .. }, false) => base.clone(),
		(Scope::Compare { tip, .. }, true) => tip.clone(),
		(Scope::Staged, false) => String::from("HEAD"),
		(Scope::Staged, true) | (Scope::Unstaged, false) => String::from(":0"),
		(Scope::Unstaged, true) => return None,
	})
}

/// Where one side's bytes come from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
	/// The side does not exist.
	None,
	/// A blob spec for `git cat-file` (`:0:path`, `HEAD:path`, `<id>:path`).
	Blob(String),
	/// A worktree path.
	Worktree(String),
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The old and new sources of `req`'s sides.
pub fn sources(repo: &Repo, req: &DiffRequest) -> Result<(Source, Source), GitError> {
	let old_path = req.old_path.as_deref().unwrap_or(&req.path);
	let tree = |base: &str| {
		if base == EMPTY_TREE {
			Source::None
		} else {
			Source::Blob(format!("{base}:{old_path}"))
		}
	};
	Ok(match &req.scope {
		Scope::Commit(id) => {
			let base = first_parent(repo, id)?.unwrap_or_else(|| EMPTY_TREE.to_owned());
			(tree(&base), Source::Blob(format!("{id}:{}", req.path)))
		},
		Scope::Range { oldest, newest } => {
			let base = first_parent(repo, oldest)?.unwrap_or_else(|| EMPTY_TREE.to_owned());
			(tree(&base), Source::Blob(format!("{newest}:{}", req.path)))
		},
		Scope::Compare { base, tip } => (tree(base), Source::Blob(format!("{tip}:{}", req.path))),
		Scope::Staged => {
			(Source::Blob(format!("HEAD:{old_path}")), Source::Blob(format!(":0:{}", req.path)))
		},
		Scope::Unstaged => {
			(Source::Blob(format!(":0:{}", req.path)), Source::Worktree(req.path.clone()))
		},
	})
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The size of a source (`None` when it does not exist).
fn size_of(repo: &Repo, source: &Source) -> Option<u64> {
	match source {
		Source::None => None,
		Source::Worktree(path) => fs::metadata(repo.abs(path)).ok().map(|m| m.len()),
		Source::Blob(spec) => repo
			.git(&["cat-file", "-s", spec])
			.ok()?
			.trim()
			.parse()
			.ok(),
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The bytes of a source (`None` when it does not exist).
fn bytes_of(repo: &Repo, source: &Source) -> Option<Vec<u8>> {
	match source {
		Source::None => None,
		Source::Worktree(path) => fs::read(repo.abs(path)).ok(),
		Source::Blob(spec) => repo.git_bytes(&["cat-file", "blob", spec], None).ok(),
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// One side of `path` from `source` of `size` bytes (`None`: it does not
/// exist): over [`MAX_FILE_BYTES`] a placeholder, else read and classified
/// with LFS pointers resolved from `store`.
fn side(repo: &Repo, source: &Source, size: Option<u64>, path: &str, store: Option<&Path>) -> Side {
	match size {
		None => Side::Empty,
		Some(size) if size > MAX_FILE_BYTES => Side::TooLarge { size, lfs: None },
		Some(_) => bytes_of(repo, source).map_or(Side::Empty, |bytes| classify(&bytes, path, store)),
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The size guard: when either side exceeds [`MAX_FILE_BYTES`], that side's
/// placeholder beside the other one classified, else `None`.
pub fn sizes_exceed(repo: &Repo, req: &DiffRequest) -> Result<Option<Assets>, GitError> {
	let (old, new) = sources(repo, req)?;
	let (old_size, new_size) = (size_of(repo, &old), size_of(repo, &new));
	if old_size.max(new_size).unwrap_or(0) <= MAX_FILE_BYTES {
		return Ok(None);
	}
	let store = lfs_store(repo);
	let store = store.as_deref();
	Ok(Some(Assets {
		old: side(repo, &old, old_size, &req.path, store),
		new: side(repo, &new, new_size, &req.path, store),
	}))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// Both sides of `req` classified (LFS pointers resolved, media with their
/// bytes), or `None` when both are diffable text.
pub fn load(repo: &Repo, req: &DiffRequest) -> Result<Option<Assets>, GitError> {
	let _span = tracing::debug_span!("asset_load", path = %req.path).entered();
	let (old, new) = sources(repo, req)?;
	let store = lfs_store(repo);
	let store = store.as_deref();
	let assets = Assets {
		old: side(repo, &old, size_of(repo, &old), &req.path, store),
		new: side(repo, &new, size_of(repo, &new), &req.path, store),
	};
	Ok((!assets.is_text()).then_some(assets))
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// Reads `spec` (`<rev>:<repo-relative path>`, `:0:<path>` for the index)
/// for a viewer: its bytes up to [`MAX_BLOB_BYTES`], an LFS pointer
/// resolved from the local store.
pub fn blob(repo: &Repo, spec: &str) -> Blob {
	let _span = tracing::debug_span!("blob", spec).entered();
	if spec.contains(['\n', '\0']) {
		return Blob::Failed(String::from("not an object name"));
	}
	let line = format!("{spec}\n");
	let check = match repo.git_bytes(&["cat-file", "--batch-check"], Some(line.as_bytes())) {
		Ok(out) => String::from_utf8_lossy(&out).trim().to_owned(),
		Err(error) => return Blob::Failed(error.to_string()),
	};
	// `<oid> <type> <size>`, or `<spec> missing` / `<spec> ambiguous`.
	let mut fields = check.rsplitn(3, ' ');
	let (size, kind, oid) = (fields.next(), fields.next(), fields.next());
	let (Some(size), Some(kind), Some(oid)) = (size, kind, oid) else {
		return if check.ends_with(" missing") {
			Blob::Missing
		} else {
			Blob::Failed(format!("{spec}: {check}"))
		};
	};
	if kind != "blob" {
		return Blob::Failed(format!("{spec} is a {kind}, not a file"));
	}
	let Ok(size) = size.parse::<u64>() else {
		return Blob::Failed(format!("{spec}: {check}"));
	};
	if size > MAX_BLOB_BYTES {
		return Blob::TooLarge { size };
	}
	let bytes = match repo.git_bytes(&["cat-file", "blob", oid], None) {
		Ok(bytes) => bytes,
		Err(error) => return Blob::Failed(error.to_string()),
	};
	let Some(pointer) = parse_lfs_pointer(&bytes) else {
		return Blob::Bytes { bytes: Arc::from(bytes), lfs: None };
	};
	if pointer.size > MAX_BLOB_BYTES {
		return Blob::TooLarge { size: pointer.size };
	}
	match lfs_object(lfs_store(repo).as_deref(), &pointer) {
		Some(object) => Blob::Bytes { bytes: Arc::from(object), lfs: Some(pointer.oid) },
		None => Blob::LfsMissing { oid: pointer.oid, size: pointer.size },
	}
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
/// The local LFS object directory: `lfs.storage` (relative to the common
/// git dir) or `<common-dir>/lfs`, plus `objects`.
fn lfs_store(repo: &Repo) -> Option<PathBuf> {
	let common = repo
		.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
		.ok()?;
	let common = PathBuf::from(common.trim());
	let storage = repo
		.git(&["config", "--get", "lfs.storage"])
		.ok()
		.map(|s| s.trim().to_owned())
		.filter(|s| !s.is_empty());
	let root = storage.map_or_else(|| common.join("lfs"), |s| common.join(s));
	Some(root.join("objects"))
}

/// Where `oid` lives under an LFS object directory: `ab/cd/abcd…`.
pub fn lfs_object_path(store: &Path, oid: &str) -> PathBuf {
	store.join(&oid[..2]).join(&oid[2..4]).join(oid)
}

/// Classifies one side's bytes.
///
/// An LFS pointer is resolved from `store` (missing or mis-sized objects
/// become [`Side::LfsMissing`], oversized ones [`Side::TooLarge`]), then
/// images and other NUL-bearing content are media (with their bytes) and
/// the rest is text.
pub fn classify(bytes: &[u8], path: &str, store: Option<&Path>) -> Side {
	let Some(pointer) = parse_lfs_pointer(bytes) else {
		return content(bytes, path, None);
	};
	if pointer.size > MAX_FILE_BYTES {
		return Side::TooLarge { size: pointer.size, lfs: Some(pointer.oid) };
	}
	match lfs_object(store, &pointer) {
		Some(object) => content(&object, path, Some(pointer.oid)),
		None => Side::LfsMissing { oid: pointer.oid, size: pointer.size },
	}
}

/// `pointer`'s object from the LFS object directory `store`, when it is
/// there with the size the pointer records.
fn lfs_object(store: Option<&Path>, pointer: &LfsPointer) -> Option<Vec<u8>> {
	let object = fs::read(lfs_object_path(store?, &pointer.oid)).ok()?;
	(object.len() as u64 == pointer.size).then_some(object)
}

/// Classifies resolved content (see [`classify`]): an image the viewer
/// draws ([`picture`]) or anything with a NUL in its head is media, the
/// rest text.
fn content(bytes: &[u8], path: &str, lfs: Option<String>) -> Side {
	let size = bytes.len() as u64;
	if picture(bytes, path) || bytes[..bytes.len().min(SNIFF_BYTES)].contains(&0) {
		Side::Media { size, lfs, bytes: Arc::from(bytes) }
	} else {
		Side::Text { size, lfs }
	}
}

/// Parses a canonical Git LFS pointer (at most 1 KiB, the spec's version
/// line first, a `sha256` oid and a size).
pub fn parse_lfs_pointer(bytes: &[u8]) -> Option<LfsPointer> {
	if bytes.len() > LFS_POINTER_MAX_BYTES {
		return None;
	}
	let text = std::str::from_utf8(bytes).ok()?;
	let mut lines = text.lines();
	if lines.next()? != LFS_VERSION {
		return None;
	}
	let (mut oid, mut size) = (None, None);
	for line in lines {
		if let Some(hex) = line.strip_prefix("oid sha256:") {
			if hex.len() == 64
				&& hex
					.bytes()
					.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
			{
				oid = Some(hex.to_owned());
			}
		} else if let Some(n) = line.strip_prefix("size ")
			&& !n.is_empty()
			&& n.bytes().all(|b| b.is_ascii_digit())
		{
			size = n.parse().ok();
		}
	}
	Some(LfsPointer { oid: oid?, size: size? })
}

/// Raster extensions previews decode.
const RASTER_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];
/// SVG extensions.
const SVG_EXTENSIONS: &[&str] = &["svg", "svgz"];

/// Whether `path`'s extension is one of `extensions` (any case).
fn has_extension(path: &str, extensions: &[&str]) -> bool {
	path
		.rsplit_once('.')
		.is_some_and(|(_, ext)| extensions.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

/// Whether `path`'s extension names an image format previews decode (SVG
/// included): its changes show as media even when git diffs them as text.
pub fn path_is_image(path: &str) -> bool {
	has_extension(path, RASTER_EXTENSIONS) || has_extension(path, SVG_EXTENSIONS)
}

/// Whether `bytes` is an image the viewer draws: a raster (by its magic
/// number) whose headers read, or an SVG document (named so, or holding an
/// `<svg` tag) that parses with a size.
fn picture(bytes: &[u8], path: &str) -> bool {
	if Format::sniff(bytes).is_some() {
		return stencil_image::info(bytes).is_ok();
	}
	svg_named_or_tagged(bytes, path)
		&& stencil_image::svg::Svg::parse(bytes)
			.ok()
			.and_then(|svg| svg.pixel_size(1.0))
			.is_some()
}

/// Whether `bytes` claims to be SVG: `path` names it so, or its text head
/// holds an `<svg` tag.
fn svg_named_or_tagged(bytes: &[u8], path: &str) -> bool {
	if has_extension(path, SVG_EXTENSIONS) {
		return true;
	}
	let head = &bytes[..bytes.len().min(SNIFF_BYTES)];
	if head.contains(&0) {
		return false;
	}
	let text = String::from_utf8_lossy(head).to_ascii_lowercase();
	text.match_indices("<svg").any(|(at, _)| {
		matches!(text.as_bytes().get(at + 4), Some(b' ' | b'\n' | b'\r' | b'\t' | b'>'))
	})
}

#[cfg(test)]
mod tests {
	use stencil_color::Rgba8;

	use super::*;

	const OID: &str = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";

	fn pointer(size: u64) -> String {
		format!("{LFS_VERSION}\noid sha256:{OID}\nsize {size}\n")
	}

	#[test]
	fn lfs_pointer_parses_only_canonical_pointers() {
		assert_eq!(
			parse_lfs_pointer(pointer(12345).as_bytes()),
			Some(LfsPointer { oid: OID.to_owned(), size: 12345 })
		);
		// CRLF pointers and extra keys still parse.
		let crlf = format!("{LFS_VERSION}\r\next-0-foo sha256:x\r\noid sha256:{OID}\r\nsize 7\r\n");
		assert_eq!(parse_lfs_pointer(crlf.as_bytes()).map(|p| p.size), Some(7));
		// Wrong version line, uppercase or short oid, missing size, oversized.
		assert_eq!(parse_lfs_pointer(b"version 2\noid sha256:aa\nsize 1\n"), None);
		let upper = pointer(1).replace(OID, &OID.to_uppercase());
		assert_eq!(parse_lfs_pointer(upper.as_bytes()), None);
		assert_eq!(parse_lfs_pointer(format!("{LFS_VERSION}\noid sha256:{OID}\n").as_bytes()), None);
		let mut big = pointer(1).into_bytes();
		big.resize(LFS_POINTER_MAX_BYTES + 1, b'\n');
		assert_eq!(parse_lfs_pointer(&big), None);
	}

	#[test]
	fn lfs_pointers_resolve_from_the_store_or_report_why_not() {
		let store = std::env::temp_dir().join(format!("git-lfs-{}", std::process::id()));
		let object = lfs_object_path(&store, OID);
		assert!(object.ends_with(format!("4d/7a/{OID}")));
		fs::create_dir_all(object.parent().unwrap()).unwrap();
		fs::write(&object, b"hello lfs\n").unwrap();

		// Present with the recorded size: the object's content is classified.
		assert_eq!(classify(pointer(10).as_bytes(), "a.txt", Some(&store)), Side::Text {
			size: 10,
			lfs:  Some(OID.to_owned()),
		});
		// Size mismatch or no store: missing.
		let missing = Side::LfsMissing { oid: OID.to_owned(), size: 11 };
		assert_eq!(classify(pointer(11).as_bytes(), "a.txt", Some(&store)), missing);
		assert_eq!(classify(pointer(11).as_bytes(), "a.txt", None), missing);
		// Larger than the guard: never read.
		let huge = MAX_FILE_BYTES + 1;
		assert_eq!(classify(pointer(huge).as_bytes(), "a.bin", Some(&store)), Side::TooLarge {
			size: huge,
			lfs:  Some(OID.to_owned()),
		});
		fs::remove_dir_all(&store).unwrap();
	}

	#[test]
	fn content_is_media_or_text() {
		let mut png = Vec::new();
		let pixels = [Rgba8([255, 0, 0, 255]), Rgba8([0, 0, 255, 128])];
		stencil_image::encode_png(2, 1, &pixels, &mut png).unwrap();
		let media = |bytes: &[u8]| Side::Media {
			size:  bytes.len() as u64,
			lfs:   None,
			bytes: Arc::from(bytes),
		};
		// By magic regardless of extension; the viewer decodes the file itself.
		assert_eq!(classify(&png, "x.dat", None), media(&png));

		let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="2.5"><rect width="4" height="2" fill="red"/></svg>"#;
		assert_eq!(classify(svg, "icon.txt", None), media(svg), "svg sniffed from its tag");
		assert!(path_is_image("icons/Mark.SVG") && path_is_image("a.webp"));
		assert!(!path_is_image("model.stl"));

		assert_eq!(classify(b"a\0b", "x.bin", None), media(b"a\0b"));
		assert_eq!(classify(b"plain", "x.txt", None), Side::Text { size: 5, lfs: None });
		// A broken image is media only when binary; a broken SVG is text.
		let broken = b"\x89PNG\r\n\x1a\n\0junk";
		assert_eq!(classify(broken, "x.png", None), media(broken));
		assert_eq!(classify(b"<svg", "broken.svg", None), Side::Text { size: 4, lfs: None });
	}

	#[test]
	fn sides_revisions_name_where_each_side_is_stored() {
		let commit = Scope::Commit(String::from("abc"));
		assert_eq!(side_rev(&commit, false).as_deref(), Some("abc^"));
		assert_eq!(side_rev(&commit, true).as_deref(), Some("abc"));
		let range = Scope::Range { oldest: String::from("a"), newest: String::from("b") };
		assert_eq!(side_rev(&range, false).as_deref(), Some("a^"));
		assert_eq!(side_rev(&range, true).as_deref(), Some("b"));
		assert_eq!(side_rev(&Scope::Staged, false).as_deref(), Some("HEAD"));
		assert_eq!(side_rev(&Scope::Staged, true).as_deref(), Some(":0"));
		assert_eq!(side_rev(&Scope::Unstaged, false).as_deref(), Some(":0"));
		assert_eq!(side_rev(&Scope::Unstaged, true), None);
	}

	#[test]
	fn blobs_read_stored_versions_and_resolve_lfs() {
		use crate::diff::tests::TempRepo;

		let temp = TempRepo::new();
		temp.write("models/part.bin", b"v1\0");
		temp.commit("first");
		temp.write("models/part.bin", b"v2\0");
		temp.git(&["add", "models/part.bin"]);
		let repo = temp.repo();
		let bytes = |b: &[u8]| Blob::Bytes { bytes: Arc::from(b), lfs: None };

		// The commit and the index hold different versions.
		assert_eq!(blob(&repo, "HEAD:models/part.bin"), bytes(b"v1\0"));
		assert_eq!(blob(&repo, ":0:models/part.bin"), bytes(b"v2\0"));
		assert_eq!(blob(&repo, "HEAD:models/none.bin"), Blob::Missing);
		assert_eq!(blob(&repo, "HEAD~5:models/part.bin"), Blob::Missing);
		assert!(matches!(blob(&repo, "HEAD:models"), Blob::Failed(why) if why.contains("tree")));
		assert!(matches!(blob(&repo, "HEAD:a\nb"), Blob::Failed(_)));

		// LFS pointers: resolved from the store, else missing.
		let object = b"lfs model bytes";
		let oid = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";
		let pointer = |size: usize| format!("{LFS_VERSION}\noid sha256:{oid}\nsize {size}\n");
		temp.write("big.glb", pointer(object.len()));
		temp.write("gone.glb", pointer(object.len() + 1));
		temp.commit("lfs");
		let store = temp.dir.join(".git/lfs/objects");
		let path = lfs_object_path(&store, oid);
		fs::create_dir_all(path.parent().unwrap()).unwrap();
		fs::write(&path, object).unwrap();
		assert_eq!(blob(&repo, "HEAD:big.glb"), Blob::Bytes {
			bytes: Arc::from(&object[..]),
			lfs:   Some(oid.to_owned()),
		});
		assert_eq!(blob(&repo, "HEAD:gone.glb"), Blob::LfsMissing {
			oid:  oid.to_owned(),
			size: object.len() as u64 + 1,
		});
		let huge = MAX_BLOB_BYTES + 1;
		temp.write("huge.glb", format!("{LFS_VERSION}\noid sha256:{oid}\nsize {huge}\n"));
		temp.git(&["add", "huge.glb"]);
		assert_eq!(blob(&repo, ":0:huge.glb"), Blob::TooLarge { size: huge });
	}
}
