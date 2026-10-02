//! The notebook blocks' image cache: output images (base64 PNG, JPEG, GIF,
//! WebP, BMP and SVG markup) and the pictures markdown cells name
//! (`attachment:NAME`, `data:` URIs, local files, `http(s)` addresses),
//! decoded, rasterized and fetched on a small pool of worker threads and
//! uploaded on the UI thread the first time they are asked for after
//! landing.
//!
//! Entries are keyed by content: a base64 payload's hash and length, a
//! file's path and modification time, an address. An SVG is rasterized at
//! the document's device scale and again when the scale changes (output
//! images; markdown pictures keep their first raster, as the kit's view
//! keeps its first answer). Output images hold their entry while shown;
//! past [`SPARE`] unheld entries the least recently used are released.

use std::{
	cell::RefCell,
	hash::Hasher as _,
	path::{Path, PathBuf},
	rc::Rc,
	sync::Arc,
	time::{Duration, SystemTime},
};

use base64::Engine as _;
use rustc_hash::{FxHashMap, FxHasher};
use stencil_image::{Format, Limits, PremulBitmap};
use stencil_kit::markdown::{OnImage, Picture};
use stencil_notebook::MimeBundle;
use stencil_ui::{
	ImageKey, Ui,
	gfx::{ImageData, ImageFormat},
};
use stencil_window::{DialogId, Wake};

use crate::view::Tern;

/// Unheld output entries kept for a quick re-show.
const SPARE: usize = 48;

/// The largest image side uploaded; bigger rasters are halved until they
/// fit (they still show at their natural CSS size).
const MAX_SIDE: u32 = 8192;

/// What decoders and rasterizers accept.
const LIMITS: Limits = Limits { side: 32_768, pixels: 128 * 1024 * 1024 };

/// The largest file or download read.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// How long a download may take, headers and body.
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);

/// Worker threads at most.
const MAX_WORKERS: usize = 3;

/// What an image is: its cache key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
	/// Inline data: its hash and length.
	Data(u64, usize),
	/// A file and its modification time.
	File(PathBuf, Option<SystemTime>),
	/// A web address.
	Url(String),
}

/// Where an image's bytes come from.
#[derive(Clone, Copy, Debug)]
pub enum Src<'s> {
	/// A base64 payload (an output's `image/*` data, a `data:…;base64,`
	/// URI).
	Base64(&'s str),
	/// Bytes as they are (SVG markup, a percent-decoded `data:` URI).
	Bytes(&'s [u8]),
	/// A local file.
	Path(&'s Path),
	/// An `http(s)` address.
	Url(&'s str),
}

/// An owned [`Src`], for the workers.
#[derive(Clone, Debug)]
enum Source {
	/// A base64 payload.
	Base64(Arc<str>),
	/// Bytes as they are.
	Bytes(Arc<[u8]>),
	/// A local file.
	Path(PathBuf),
	/// A web address.
	Url(String),
}

/// What a worker is asked.
struct Job {
	/// The entry.
	key:    Key,
	/// Its bytes.
	source: Source,
	/// Device scale for an SVG.
	scale:  f32,
}

/// What a worker made of a [`Job`].
struct Done {
	/// The entry.
	key:    Key,
	/// The job's bytes (kept by an SVG's entry to rasterize again).
	source: Source,
	/// The raster and natural CSS size, or why there is none.
	result: Result<Raster, String>,
}

/// A decoded or rasterized image, ready to upload.
struct Raster {
	/// Width in px.
	width:  u32,
	/// Height in px.
	height: u32,
	/// Premultiplied RGBA bytes.
	bytes:  Vec<u8>,
	/// Natural size in CSS px.
	size:   [f32; 2],
	/// Rasterized from an SVG (again at another scale).
	vector: bool,
	/// The scale an SVG was rasterized at.
	scale:  f32,
}

/// Where an entry stands.
enum Slot {
	/// Out at a worker; its size when the header told.
	Loading(Option<[f32; 2]>),
	/// Landed, not uploaded yet (a re-raster lands over the upload shown,
	/// with its size).
	Landed(Raster, Option<(ImageKey, [f32; 2])>),
	/// Uploaded.
	Ready(ImageKey, [f32; 2]),
	/// Unreadable.
	Missing,
}

/// One cache entry.
struct Entry {
	/// Where it stands.
	slot:    Slot,
	/// The bytes of an SVG, kept to rasterize again.
	vector:  Option<Source>,
	/// The scale its raster is for (SVG).
	scale:   f32,
	/// A raster job is out.
	pending: bool,
	/// Held by every output showing it.
	anchor:  Rc<()>,
	/// A markdown view was given it (never released).
	pinned:  bool,
	/// When it was last asked for (a counter).
	used:    u64,
}

/// A shown output's claim on its image: the entry stays while one lives.
#[derive(Clone, Debug)]
pub struct Hold(#[expect(dead_code, reason = "held for its reference count")] Rc<()>);

/// A Save image as… / Save… waiting for its dialog.
#[derive(Clone, Debug)]
pub struct Save {
	/// The bytes to write.
	pub bytes: Arc<[u8]>,
	/// What the toast calls it (`image`, `PDF`).
	pub noun:  &'static str,
}

/// The worker pool.
struct Pool {
	/// Jobs out.
	jobs:    kanal::Sender<Job>,
	/// Results in.
	results: kanal::Receiver<Done>,
}

/// The cache's state.
#[derive(Default)]
struct State {
	/// Entries by key.
	entries: FxHashMap<Key, Entry>,
	/// The workers, once one job was asked for.
	pool:    Option<Pool>,
	/// Wakes the window when a job is done.
	wake:    Option<Wake>,
	/// Use counter.
	tick:    u64,
	/// Save dialogs waiting.
	saves:   FxHashMap<DialogId, Save>,
}

/// The notebook blocks' image cache (clones share it).
#[derive(Clone, Default)]
pub struct Images(Rc<RefCell<State>>);

impl Images {
	/// Sets what wakes the window when an image lands.
	pub fn set_wake(&self, wake: Wake) {
		self.0.borrow_mut().wake = Some(wake);
	}

	/// Takes the images that landed since the last call; true when any did
	/// (then [`super::OutputArea::refresh_images`] and the markdown views'
	/// `refresh_images` show them).
	pub fn poll(&self) -> bool {
		let mut state = self.0.borrow_mut();
		let Some(pool) = &state.pool else {
			return false;
		};
		let mut done = Vec::new();
		while let Ok(Some(d)) = pool.results.try_recv() {
			done.push(d);
		}
		if done.is_empty() {
			return false;
		}
		for Done { key, source, result } in done {
			let Some(entry) = state.entries.get_mut(&key) else {
				continue;
			};
			entry.pending = false;
			let shown = match std::mem::replace(&mut entry.slot, Slot::Missing) {
				Slot::Ready(image, size) => Some((image, size)),
				Slot::Landed(_, shown) => shown,
				Slot::Loading(_) | Slot::Missing => None,
			};
			entry.slot = match result {
				Ok(raster) => {
					entry.scale = raster.scale;
					if raster.vector {
						entry.vector = Some(source);
					}
					Slot::Landed(raster, shown)
				},
				Err(e) => {
					tracing::debug!(error = %e, "notebook image unreadable");
					shown.map_or(Slot::Missing, |(image, size)| Slot::Ready(image, size))
				},
			};
		}
		true
	}

	/// Remembers a Save dialog's bytes until it answers.
	pub fn track_save(&self, dialog: DialogId, save: Save) {
		self.0.borrow_mut().saves.insert(dialog, save);
	}

	/// The bytes Save dialog `dialog` was opened for (taken).
	pub fn take_save(&self, dialog: DialogId) -> Option<Save> {
		self.0.borrow_mut().saves.remove(&dialog)
	}

	/// The key `src` is cached under; `None` for a file that is not there.
	pub fn key(src: Src<'_>) -> Option<Key> {
		match src {
			Src::Base64(data) => Some(Key::Data(hash(data.as_bytes()), data.len())),
			Src::Bytes(bytes) => Some(Key::Data(hash(bytes), bytes.len())),
			Src::Path(path) => {
				let meta = std::fs::metadata(path).ok()?;
				meta
					.is_file()
					.then(|| Key::File(path.to_owned(), meta.modified().ok()))
			},
			Src::Url(url) => Some(Key::Url(url.to_owned())),
		}
	}

	/// What output images show for `src`, and the hold keeping it cached
	/// while shown; a miss starts the work. `hint`: the size the header
	/// promises, for the placeholder.
	pub fn picture(
		&self,
		ui: &mut Ui<Tern>,
		src: Src<'_>,
		hint: Option<[f32; 2]>,
	) -> (Option<Key>, Picture, Option<Hold>) {
		let Some(key) = Self::key(src) else {
			return (None, Picture::Missing, None);
		};
		self.start(&key, src, hint, ui.scale, false);
		let (picture, hold) = self.show(ui, &key);
		(Some(key), picture, hold)
	}

	/// What the image under `key` shows now (after [`Self::picture`]
	/// started it), re-rasterizing an SVG whose scale changed.
	pub fn show(&self, ui: &mut Ui<Tern>, key: &Key) -> (Picture, Option<Hold>) {
		let scale = ui.scale;
		let mut state = self.0.borrow_mut();
		state.tick += 1;
		let tick = state.tick;
		let Some(entry) = state.entries.get_mut(key) else {
			return (Picture::Missing, None);
		};
		entry.used = tick;
		upload(ui, entry);
		let picture = match &entry.slot {
			Slot::Ready(image, size) => Picture::Ready { key: *image, size: *size },
			Slot::Loading(size) => Picture::Loading { size: *size },
			Slot::Landed(..) | Slot::Missing => Picture::Missing,
		};
		let hold = Hold(Rc::clone(&entry.anchor));
		let rescale = entry.vector.clone().filter(|_| {
			!entry.pinned
				&& !entry.pending
				&& (entry.scale - scale).abs() > f32::EPSILON
				&& matches!(entry.slot, Slot::Ready(..))
		});
		if let Some(source) = rescale {
			entry.pending = true;
			state.send(Job { key: key.clone(), source, scale });
		}
		state.sweep(ui);
		(picture, Some(hold))
	}

	/// Starts the work for `key` unless it is cached; `pinned`: a markdown
	/// view asks (the entry is never released).
	fn start(&self, key: &Key, src: Src<'_>, hint: Option<[f32; 2]>, scale: f32, pinned: bool) {
		let mut state = self.0.borrow_mut();
		if let Some(entry) = state.entries.get_mut(key) {
			entry.pinned |= pinned;
			return;
		}
		let source = match src {
			Src::Base64(data) => Source::Base64(Arc::from(data)),
			Src::Bytes(bytes) => Source::Bytes(Arc::from(bytes)),
			Src::Path(path) => Source::Path(path.to_owned()),
			Src::Url(url) => Source::Url(url.to_owned()),
		};
		state.entries.insert(key.clone(), Entry {
			slot: Slot::Loading(hint),
			vector: None,
			scale,
			pending: true,
			anchor: Rc::new(()),
			pinned,
			used: 0,
		});
		state.send(Job { key: key.clone(), source, scale });
	}

	/// A markdown view's image resolver: `attachment:NAME` (from
	/// `attachments`), `data:` URIs, `http(s)` addresses and files (absolute,
	/// `file://`, or relative to `dir`).
	pub fn resolver(
		&self,
		dir: PathBuf,
		attachments: Option<std::collections::BTreeMap<String, MimeBundle>>,
	) -> OnImage<Tern> {
		let images = self.clone();
		Rc::new(move |ui: &mut Ui<Tern>, src: &str| {
			images.lookup(ui, &dir, attachments.as_ref(), src, true).1
		})
	}

	/// What image source `src` (as an `img` or markdown image names it)
	/// shows, its key and the hold an output keeps while showing it;
	/// `pinned`: a markdown view asks (its entry is never released).
	pub fn lookup(
		&self,
		ui: &mut Ui<Tern>,
		dir: &Path,
		attachments: Option<&std::collections::BTreeMap<String, MimeBundle>>,
		src: &str,
		pinned: bool,
	) -> (Option<Key>, Picture, Option<Hold>) {
		const MISSING: (Option<Key>, Picture, Option<Hold>) = (None, Picture::Missing, None);
		let src = src.trim();
		let decoded;
		let path;
		let from = if let Some(name) = src.strip_prefix("attachment:") {
			let Some(data) = attachments
				.and_then(|a| a.get(name).or_else(|| a.get(&percent_decode(name))))
				.and_then(|bundle| {
					bundle
						.0
						.iter()
						.find(|(mime, _)| mime.starts_with("image/"))
						.and_then(|(mime, v)| Some((mime.as_str(), v.as_str()?)))
				})
			else {
				return MISSING;
			};
			if data.0 == "image/svg+xml" {
				Src::Bytes(data.1.as_bytes())
			} else {
				Src::Base64(data.1)
			}
		} else if let Some(uri) = src.strip_prefix("data:") {
			let Some(data) = data_uri(uri) else {
				return MISSING;
			};
			decoded = data;
			match &decoded {
				DataUri::Base64(b) => Src::Base64(b),
				DataUri::Bytes(b) => Src::Bytes(b),
			}
		} else if src.starts_with("http://") || src.starts_with("https://") {
			Src::Url(src)
		} else {
			let Some(p) = local_path(dir, src) else {
				return MISSING;
			};
			path = p;
			Src::Path(&path)
		};
		let Some(key) = Self::key(from) else {
			return MISSING;
		};
		self.start(&key, from, header_size(from), ui.scale, pinned);
		let (picture, hold) = self.show(ui, &key);
		(Some(key), picture, hold)
	}
}

impl State {
	/// Hands `job` to the workers, starting them on the first.
	fn send(&mut self, job: Job) {
		if self.pool.is_none() {
			self.pool = Some(spawn(self.wake.clone()));
		}
		if let Some(pool) = &self.pool
			&& pool.jobs.send(job).is_err()
		{
			tracing::warn!("notebook image workers are gone");
		}
	}

	/// Releases the least recently used unheld output entries past
	/// [`SPARE`].
	fn sweep(&mut self, ui: &mut Ui<Tern>) {
		let unheld = |e: &Entry| !e.pinned && !e.pending && Rc::strong_count(&e.anchor) == 1;
		let spare = self.entries.values().filter(|e| unheld(e)).count();
		if spare <= SPARE {
			return;
		}
		let mut old: Vec<(u64, Key)> = self
			.entries
			.iter()
			.filter(|(_, e)| unheld(e))
			.map(|(k, e)| (e.used, k.clone()))
			.collect();
		old.sort_unstable_by_key(|(used, _)| *used);
		for (_, key) in old.into_iter().take(spare - SPARE) {
			if let Some(entry) = self.entries.remove(&key) {
				match entry.slot {
					Slot::Ready(image, _) | Slot::Landed(_, Some((image, _))) => ui.remove_image(image),
					_ => {},
				}
			}
		}
	}
}

/// Uploads `entry`'s landed raster (releasing the one it replaces).
fn upload(ui: &mut Ui<Tern>, entry: &mut Entry) {
	if !matches!(entry.slot, Slot::Landed(..)) {
		return;
	}
	let Slot::Landed(raster, shown) = std::mem::replace(&mut entry.slot, Slot::Missing) else {
		return;
	};
	if let Some((old, _)) = shown {
		ui.remove_image(old);
	}
	let image = ui.add_image(ImageData {
		width:  raster.width,
		height: raster.height,
		format: ImageFormat::Rgba8Premul,
		bytes:  raster.bytes,
	});
	entry.slot = Slot::Ready(image, raster.size);
}

/// Starts the worker threads: they take jobs until the cache is dropped.
fn spawn(wake: Option<Wake>) -> Pool {
	let (jobs, inbox) = kanal::unbounded::<Job>();
	let (outbox, results) = kanal::unbounded::<Done>();
	let workers = std::thread::available_parallelism()
		.map_or(1, |n| n.get().saturating_sub(1))
		.clamp(1, MAX_WORKERS);
	for i in 0..workers {
		let (inbox, outbox, wake) = (inbox.clone(), outbox.clone(), wake.clone());
		let spawned = std::thread::Builder::new()
			.name(format!("notebook-images-{i}"))
			.spawn(move || {
				while let Ok(job) = inbox.recv() {
					let _span = tracing::debug_span!("notebook_image").entered();
					let result = run(&job.source, job.scale);
					if outbox
						.send(Done { key: job.key, source: job.source, result })
						.is_err()
					{
						break;
					}
					if let Some(wake) = &wake {
						wake();
					}
				}
			});
		if let Err(e) = spawned {
			tracing::error!(error = %e, "cannot start a notebook image worker");
		}
	}
	Pool { jobs, results }
}

/// Reads, decodes or rasterizes one image (on a worker).
fn run(source: &Source, scale: f32) -> Result<Raster, String> {
	let bytes: Arc<[u8]> = match source {
		Source::Base64(data) => {
			let clean: Vec<u8> = data.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
			base64::engine::general_purpose::STANDARD_PAD_INDIFFERENT
				.decode(clean)
				.map_err(|e| e.to_string())?
				.into()
		},
		Source::Bytes(bytes) => Arc::clone(bytes),
		Source::Path(path) => read_file(path)?.into(),
		Source::Url(url) => fetch(url)?.into(),
	};
	if let Some(format) = Format::sniff(&bytes) {
		let bitmap = stencil_image::decode(format, &bytes, LIMITS).map_err(|e| e.to_string())?;
		let size = [bitmap.width as f32, bitmap.height as f32];
		return Ok(raster(bitmap.premultiply(), size, false, 1.0));
	}
	let svg = stencil_image::svg::Svg::parse(&bytes).map_err(|e| e.to_string())?;
	let size = svg.size();
	let bitmap = svg
		.rasterize(scale, None, LIMITS)
		.map_err(|e| e.to_string())?;
	Ok(raster(bitmap, size, true, scale))
}

/// A raster from `bitmap`, halved until it fits [`MAX_SIDE`].
fn raster(mut bitmap: PremulBitmap, size: [f32; 2], vector: bool, scale: f32) -> Raster {
	while bitmap.width.max(bitmap.height) > MAX_SIDE {
		bitmap = stencil_image::halve(&bitmap);
	}
	Raster {
		width: bitmap.width,
		height: bitmap.height,
		bytes: bitmap.pixels.iter().flat_map(|p| p.0).collect(),
		size,
		vector,
		scale,
	}
}

/// Reads `path`, at most [`MAX_BYTES`].
fn read_file(path: &Path) -> Result<Vec<u8>, String> {
	use std::io::Read as _;
	let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
	let mut bytes = Vec::new();
	file
		.take(MAX_BYTES + 1)
		.read_to_end(&mut bytes)
		.map_err(|e| e.to_string())?;
	if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BYTES {
		return Err(String::from("file too large"));
	}
	Ok(bytes)
}

/// Downloads `url` within [`FETCH_TIMEOUT`], at most [`MAX_BYTES`].
fn fetch(url: &str) -> Result<Vec<u8>, String> {
	use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
	let tls = TlsConfig::builder()
		.provider(TlsProvider::Rustls)
		.root_certs(RootCerts::PlatformVerifier)
		.build();
	let agent: ureq::Agent = ureq::Agent::config_builder()
		.tls_config(tls)
		.timeout_global(Some(FETCH_TIMEOUT))
		.max_redirects(5)
		.user_agent(format!("Tern/{}", crate::VERSION))
		.build()
		.into();
	let mut response = agent.get(url).call().map_err(|e| e.to_string())?;
	response
		.body_mut()
		.with_config()
		.limit(MAX_BYTES)
		.read_to_vec()
		.map_err(|e| e.to_string())
}

/// A 64-bit hash of `bytes`.
fn hash(bytes: &[u8]) -> u64 {
	let mut h = FxHasher::default();
	h.write(bytes);
	h.finish()
}

/// A `data:` URI's payload (after `data:`).
enum DataUri {
	/// Base64.
	Base64(String),
	/// Percent-decoded bytes.
	Bytes(Vec<u8>),
}

/// Splits a `data:` URI (after `data:`) into its payload.
fn data_uri(uri: &str) -> Option<DataUri> {
	let (head, data) = uri.split_once(',')?;
	if head.split(';').any(|p| p.eq_ignore_ascii_case("base64")) {
		Some(DataUri::Base64(percent_decode(data)))
	} else {
		Some(DataUri::Bytes(percent_decode(data).into_bytes()))
	}
}

/// `text` with `%XX` escapes decoded (invalid ones kept).
pub fn percent_decode(text: &str) -> String {
	if !text.contains('%') {
		return text.to_owned();
	}
	let bytes = text.as_bytes();
	let mut out = Vec::with_capacity(bytes.len());
	let mut i = 0;
	while i < bytes.len() {
		if bytes[i] == b'%'
			&& let Some(hex) = bytes.get(i + 1..i + 3)
			&& let Ok(hex) = std::str::from_utf8(hex)
			&& let Ok(b) = u8::from_str_radix(hex, 16)
		{
			out.push(b);
			i += 3;
		} else {
			out.push(bytes[i]);
			i += 1;
		}
	}
	String::from_utf8_lossy(&out).into_owned()
}

/// The local file image source `src` names: `file://`, absolute, `~/`, or
/// relative to `dir`; query and fragment dropped.
pub fn local_path(dir: &Path, src: &str) -> Option<PathBuf> {
	let src = src.split(['?', '#']).next().unwrap_or(src);
	if src.is_empty() || src.contains("://") && !src.starts_with("file://") {
		return None;
	}
	let src = percent_decode(src.strip_prefix("file://").unwrap_or(src));
	let path = if let Some(rest) = src.strip_prefix("~/") {
		std::env::home_dir()?.join(rest)
	} else {
		let p = PathBuf::from(&src);
		if p.is_absolute() { p } else { dir.join(p) }
	};
	Some(path)
}

/// The size a PNG or GIF header (inside the first bytes of `src`)
/// promises, in px: the placeholder holds it until the image lands.
pub fn header_size(src: Src<'_>) -> Option<[f32; 2]> {
	let head: Vec<u8> = match src {
		Src::Base64(data) => {
			let prefix: Vec<u8> = data
				.bytes()
				.filter(|b| !b.is_ascii_whitespace())
				.take(44)
				.collect();
			base64::engine::general_purpose::STANDARD_NO_PAD_INDIFFERENT
				.decode(&prefix[..prefix.len() / 4 * 4])
				.ok()?
		},
		Src::Bytes(bytes) => bytes.get(..32)?.to_vec(),
		Src::Path(_) | Src::Url(_) => return None,
	};
	let [w, h] = dimensions(&head)?;
	Some([w as f32, h as f32])
}

/// Width and height from a PNG (`IHDR`) or GIF (logical screen) header.
fn dimensions(head: &[u8]) -> Option<[u32; 2]> {
	if head.starts_with(b"\x89PNG\r\n\x1a\n") && head.get(12..16) == Some(b"IHDR") {
		let be = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
		return Some([be(16)?, be(20)?]).filter(|[w, h]| *w > 0 && *h > 0);
	}
	if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
		let le =
			|at: usize| Some(u32::from(u16::from_le_bytes(head.get(at..at + 2)?.try_into().ok()?)));
		return Some([le(6)?, le(8)?]).filter(|[w, h]| *w > 0 && *h > 0);
	}
	None
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn headers_promise_sizes() {
		let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
		png.extend_from_slice(&640u32.to_be_bytes());
		png.extend_from_slice(&480u32.to_be_bytes());
		assert_eq!(dimensions(&png), Some([640, 480]));
		let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
		assert_eq!(header_size(Src::Base64(&b64)), Some([640.0, 480.0]));
		assert_eq!(dimensions(b"GIF89a\x10\x00\x20\x00"), Some([16, 32]));
		assert_eq!(dimensions(b"<svg"), None);
	}

	#[test]
	fn sources_resolve_against_the_notebook() {
		let dir = Path::new("/nb");
		assert_eq!(local_path(dir, "img/a%20b.png?x=1"), Some(PathBuf::from("/nb/img/a b.png")));
		assert_eq!(local_path(dir, "file:///tmp/x.png"), Some(PathBuf::from("/tmp/x.png")));
		assert_eq!(local_path(dir, "/abs.png#frag"), Some(PathBuf::from("/abs.png")));
		assert_eq!(local_path(dir, "ftp://x/y.png"), None);
		assert!(matches!(data_uri("image/png;base64,AAAA"), Some(DataUri::Base64(b)) if b == "AAAA"));
		assert!(
			matches!(data_uri("image/svg+xml;utf8,%3Csvg%3E"), Some(DataUri::Bytes(b)) if b == b"<svg>")
		);
	}
}
