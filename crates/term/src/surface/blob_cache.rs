//! TSP blobs on disk ([`crate::Config::blob_cache`]): a content-addressed
//! folder of `<sha256 hex>` files holding every blob a screen received.
//!
//! Snapshots carry surface documents but not their blobs, so a restored
//! screen (a window attaching to its daemon, a pane restored after a crash)
//! reads the images its documents name back from here instead of waiting for
//! a program that sent them once and won't again. The bytes are the ones the
//! program transmitted, so this works for programs on other hosts (ssh) too.
//! Files are written off the parsing thread, atomically (temp file, rename),
//! and verified against their name when read; [`prune`] bounds the folder.

use std::{fs, io::Write as _, path::Path, sync::Arc, time::SystemTime};

use stencil_image::Format;

use super::{MAX_BLOB, sha256_hex};

/// Whether `id` is a blob id: 64 lowercase hex digits, so it is safe as a
/// file name. Ids read from documents are program-controlled.
fn is_id(id: &str) -> bool {
	id.len() == 64
		&& id
			.bytes()
			.all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Keeps blob `id` in `dir` unless it is there already, on a background
/// thread; failures (no space, no folder) only cost the blob's survival.
pub(crate) fn save(dir: &Path, id: &str, bytes: Arc<[u8]>) {
	if !is_id(id) {
		return;
	}
	let path = dir.join(id);
	if path.exists() {
		return;
	}
	let dir = dir.to_owned();
	#[cfg(not(target_arch = "wasm32"))]
	std::thread::Builder::new()
		.name("stencil-term-blob".into())
		.spawn(move || {
			if let Err(e) = write(&dir, &path, &bytes) {
				tracing::warn!(path = %path.display(), error = %e, "cannot cache surface blob");
			}
		})
		.expect("failed to spawn thread");
	#[cfg(target_arch = "wasm32")]
	if let Err(e) = write(&dir, &path, &bytes) {
		tracing::warn!(path = %path.display(), error = %e, "cannot cache surface blob");
	}
}

/// Writes `bytes` to `path` through a temporary file in `dir`, so a reader
/// never sees a partial blob.
fn write(dir: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
	let _span = tracing::debug_span!("blob_save", bytes = bytes.len()).entered();
	fs::create_dir_all(dir)?;
	let tmp = path.with_extension(format!("tmp{}", std::process::id()));
	let mut file = fs::File::create(&tmp)?;
	file.write_all(bytes)?;
	drop(file);
	fs::rename(&tmp, path).inspect_err(|_| {
		let _ = fs::remove_file(&tmp);
	})
}

/// Blob `id` from `dir` with the MIME type its bytes show ([`sniff_mime`]),
/// when the file is there, at most [`MAX_BLOB`] bytes and still hashes to
/// `id`. Reading marks it used for [`prune`].
pub(crate) fn load(dir: &Path, id: &str) -> Option<(String, Vec<u8>)> {
	let _span = tracing::debug_span!("blob_load").entered();
	if !is_id(id) {
		return None;
	}
	let path = dir.join(id);
	let file = fs::File::open(&path)
		.inspect_err(|e| {
			if e.kind() != std::io::ErrorKind::NotFound {
				tracing::warn!(path = %path.display(), error = %e, "cannot open cached surface blob");
			}
		})
		.ok()?;
	let meta = file
		.metadata()
		.inspect_err(|e| {
			tracing::warn!(path = %path.display(), error = %e, "cannot inspect cached surface blob");
		})
		.ok()?;
	if !meta.is_file() || usize::try_from(meta.len()).ok()? > MAX_BLOB {
		return None;
	}
	let bytes = fs::read(&path)
		.inspect_err(|e| {
			tracing::warn!(path = %path.display(), error = %e, "cannot read cached surface blob");
		})
		.ok()?;
	if sha256_hex(&bytes) != id {
		tracing::warn!(path = %path.display(), "cached surface blob checksum mismatch");
		return None;
	}
	if let Err(e) = file.set_modified(SystemTime::now()) {
		tracing::debug!(path = %path.display(), error = %e, "cannot refresh cached surface blob");
	}
	Some((sniff_mime(&bytes).to_owned(), bytes))
}

/// Deletes the least recently used blobs in `dir` until the rest fit in
/// `max_bytes`.
///
/// Use is the modification time, which [`load`] refreshes; temporary files
/// a crashed writer left go too. Embedders call it now and then, off the UI
/// thread (Tern: when its daemon starts).
///
/// # Errors
/// `dir` can't be listed (a missing folder is not an error).
pub fn prune(dir: &Path, max_bytes: u64) -> std::io::Result<()> {
	let _span = tracing::debug_span!("blob_prune", path = %dir.display(), max_bytes).entered();
	let entries = match fs::read_dir(dir) {
		Ok(entries) => entries,
		Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
		Err(error) => return Err(error),
	};
	let mut blobs = Vec::new();
	for entry in entries.flatten() {
		let name = entry.file_name();
		let Some(name) = name.to_str() else { continue };
		let Ok(meta) = entry.metadata() else { continue };
		let used = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
		if !is_id(name) {
			// An hour-old temporary file's writer is gone; a newer one may be
			// mid-write.
			let stale = used.elapsed().is_ok_and(|age| age.as_secs() > 3600);
			if name.contains(".tmp") && stale {
				let _ = fs::remove_file(entry.path());
			}
			continue;
		}
		blobs.push((used, meta.len(), entry.path()));
	}
	let mut total: u64 = blobs.iter().map(|(_, len, _)| len).sum();
	blobs.sort_unstable_by_key(|(used, ..)| *used);
	for (_, len, path) in blobs {
		if total <= max_bytes {
			break;
		}
		if fs::remove_file(&path).is_ok() {
			total -= len;
		}
	}
	Ok(())
}

/// The MIME type of blob bytes read back from disk: the raster formats by
/// magic number, SVG by its root element, else empty.
fn sniff_mime(bytes: &[u8]) -> &'static str {
	match Format::sniff(bytes) {
		Some(Format::Png) => "image/png",
		Some(Format::Jpeg) => "image/jpeg",
		Some(Format::Gif) => "image/gif",
		Some(Format::Webp) => "image/webp",
		Some(Format::Bmp) => "image/bmp",
		Some(Format::Ico) => "image/x-icon",
		Some(Format::Tiff) => "image/tiff",
		None => {
			let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);
			let head = head.trim_start_matches('\u{feff}').trim_start();
			if head.starts_with("<svg") || (head.starts_with("<?xml") && head.contains("<svg")) {
				"image/svg+xml"
			} else {
				""
			}
		},
	}
}
