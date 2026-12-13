//! Async thumbnail pipeline for the Files (Explorer) block.
//!
//! Decodes raster images (PNG, JPEG, WebP, GIF, BMP, TIFF, AVIF, PSD, ICO,
//! QOI, etc.) off the UI thread via `stencil-image`, downsamples them with
//! `halve_premul` to at most [`MAX_THUMB_PX`] on the long edge, uploads them
//! into `stencil-ui` as `ImageKey`s, and caches them in a bounded LRU.
//!
//! Works on both local hosts (direct read on the utility worker thread) and
//! remote hosts (bytes fetched through the host's file hub via
//! `file::fetch_range`).

use std::{cell::RefCell, collections::VecDeque, path::PathBuf, rc::Rc, sync::Arc};

use stencil_hash::{HashMap, HashSet};
use stencil_image::{Format, Limits, PremulBitmap, decode, halve, thumbnail};
use stencil_thread::{Builder, Qos, Wake};
use stencil_ui::{
	ImageKey, NodeId, PaintCx, Painted, Ui,
	gfx::{self, ImageData, ImageFormat},
};

use crate::{
	session::{
		file::FileRef,
		hosts::{self, HostId},
	},
	view::{Tern, file},
};

/// Maximum thumbnail dimension along the long edge (px).
const MAX_THUMB_PX: u32 = 256;
/// Maximum file size read for a thumbnail (bytes).
const MAX_THUMB_BYTES: u64 = 16 << 20;
/// Maximum cached GPU thumbnails across all Explorer blocks.
const CACHE_CAP: usize = 384;
/// Maximum in-flight remote byte fetches at once.
const MAX_REMOTE_INFLIGHT: usize = 8;
/// Prefix for `file::fetch_range` keys belonging to Explorer thumbnails.
pub const FETCH_PREFIX: &str = "exp-thumb:";

/// Cache key: `(host, path, mtime, size)`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ThumbKey {
	pub host:  HostId,
	pub path:  PathBuf,
	pub mtime: i64,
	pub size:  u64,
}

impl ThumbKey {
	fn encode_fetch_key(&self) -> String {
		format!("{FETCH_PREFIX}{}:{}:{}:{}", self.host, self.mtime, self.size, self.path.display())
	}
}

/// Work submitted to the background thumbnail thread.
enum Job {
	Local(ThumbKey),
	Bytes(ThumbKey, Arc<[u8]>),
}

/// Result returned from the background thumbnail thread.
struct Decoded {
	key:    ThumbKey,
	bitmap: Option<PremulBitmap>,
}

/// Shared map from cache key to uploaded GPU `ImageKey` + aspect ratio.
#[derive(Clone, Copy)]
pub struct Uploaded {
	pub image:  ImageKey,
	pub width:  u32,
	pub height: u32,
}

type ImageMap = Rc<RefCell<HashMap<ThumbKey, Uploaded>>>;

/// Window-wide thumbnail cache and worker for Explorer blocks.
pub struct ThumbCache {
	images:  ImageMap,
	order:   VecDeque<ThumbKey>,
	failed:  HashSet<ThumbKey>,
	pending: HashSet<ThumbKey>,
	remote:  HashMap<String, ThumbKey>,
	nodes:   HashMap<ThumbKey, Vec<NodeId>>,
	tx:      Option<flume::Sender<Job>>,
	rx:      Option<flume::Receiver<Decoded>>,
}

impl Default for ThumbCache {
	fn default() -> Self {
		Self {
			images:  Rc::new(RefCell::new(HashMap::default())),
			order:   VecDeque::new(),
			failed:  HashSet::default(),
			pending: HashSet::default(),
			remote:  HashMap::default(),
			nodes:   HashMap::default(),
			tx:      None,
			rx:      None,
		}
	}
}

impl ThumbCache {
	/// Starts the background decoder thread if not already running.
	fn ensure_worker(&mut self, wake: Wake) {
		if self.tx.is_some() {
			return;
		}
		let (job_tx, job_rx) = flume::unbounded::<Job>();
		let (out_tx, out_rx) = flume::unbounded::<Decoded>();
		if Builder::new("explorer-thumbs", Qos::Utility)
			.spawn(move || {
				while let Ok(job) = job_rx.recv() {
					let (key, bytes) = match job {
						Job::Local(key) => {
							let bytes = read_local_capped(&key.path);
							(key, bytes)
						},
						Job::Bytes(key, bytes) => (key, Some(bytes)),
					};
					let bitmap = bytes.as_deref().and_then(decode_thumb);
					if out_tx.send(Decoded { key, bitmap }).is_err() {
						break;
					}
					wake.wake();
				}
			})
			.is_ok()
		{
			self.tx = Some(job_tx);
			self.rx = Some(out_rx);
		}
	}

	/// Requests a thumbnail for `key`, attaching repaint notification to `node`.
	/// Returns whether an uploaded image is already ready.
	pub fn request(app: &mut Tern, pane_id: u64, key: ThumbKey, node: NodeId, cover: bool) -> bool {
		let wake = app.source_wake(crate::view::woken::Source::Explorer);
		let images = Rc::clone(&app.explorer.thumbs.images);
		app.ui
			.set_painted(node, ThumbBox { images, key: key.clone(), cover });

		if app.explorer.thumbs.images.borrow().contains_key(&key) {
			app.ui.add_class(node, "has-thumb");
			return true;
		}

		let slot = app.explorer.thumbs.nodes.entry(key.clone()).or_default();
		if slot.len() >= 16 {
			let ui = &app.ui;
			slot.retain(|&n| ui.contains(n));
		}
		slot.push(node);

		if app.explorer.thumbs.failed.contains(&key) || app.explorer.thumbs.pending.contains(&key) {
			return false;
		}

		app.explorer.thumbs.ensure_worker(wake);

		if hosts::on_this_machine(key.host) {
			app.explorer.thumbs.pending.insert(key.clone());
			if let Some(tx) = &app.explorer.thumbs.tx {
				let _ = tx.send(Job::Local(key));
			}
		} else if app.explorer.thumbs.remote.len() < MAX_REMOTE_INFLIGHT {
			let fetch_key = key.encode_fetch_key();
			app.explorer.thumbs.pending.insert(key.clone());
			app.explorer
				.thumbs
				.remote
				.insert(fetch_key.clone(), key.clone());
			let file_ref = FileRef { host: key.host, path: key.path };
			file::fetch_range(app, pane_id, &file_ref, 0..MAX_THUMB_BYTES, fetch_key);
		}
		false
	}

	/// Hands completed remote byte fetches for `pane_id` to the decoder thread.
	pub fn poll_remote(app: &mut Tern, pane_id: u64) {
		let arrived = file::fetched_bytes_under(app, pane_id, FETCH_PREFIX);
		if arrived.is_empty() {
			return;
		}
		let wake = app.source_wake(crate::view::woken::Source::Explorer);
		app.explorer.thumbs.ensure_worker(wake);
		for (fetch_key, res) in arrived {
			let Some(key) = app.explorer.thumbs.remote.remove(&fetch_key) else {
				continue;
			};
			match res {
				Ok(bytes) => {
					if let Some(tx) = &app.explorer.thumbs.tx {
						let _ = tx.send(Job::Bytes(key, bytes));
					}
				},
				Err(_) => {
					app.explorer.thumbs.pending.remove(&key);
					app.explorer.thumbs.failed.insert(key);
				},
			}
		}
	}

	/// Drains decoded thumbnails, uploads them into `ui`, and marks mounted
	/// thumbnail nodes for repaint.
	pub fn poll_decoded(&mut self, ui: &mut Ui<Tern>) -> bool {
		let Some(rx) = &self.rx else {
			return false;
		};
		let mut changed = false;
		let mut batch = Vec::new();
		while let Ok(item) = rx.try_recv() {
			batch.push(item);
			if batch.len() >= 16 {
				break;
			}
		}
		for Decoded { key, bitmap } in batch {
			self.pending.remove(&key);
			if let Some(bm) = bitmap {
				let image = ui.add_image(ImageData {
					width:  bm.width,
					height: bm.height,
					format: ImageFormat::Rgba8Premul,
					bytes:  bm.pixels.iter().flat_map(|px| px.0).collect(),
				});
				self.images.borrow_mut().insert(key.clone(), Uploaded {
					image,
					width: bm.width,
					height: bm.height,
				});
				self.order.push_back(key.clone());
				while self.order.len() > CACHE_CAP {
					if let Some(old) = self.order.pop_front() {
						if let Some(removed) = self.images.borrow_mut().remove(&old) {
							ui.remove_image(removed.image);
						}
						self.nodes.remove(&old);
					}
				}
				if let Some(nodes) = self.nodes.get_mut(&key) {
					nodes.retain(|&n| ui.contains(n));
					for &n in nodes.iter() {
						ui.add_class(n, "has-thumb");
						ui.mark_paint(n);
					}
				}
				changed = true;
			} else {
				self.failed.insert(key);
			}
		}
		changed
	}
}

/// Reads a local file up to [`MAX_THUMB_BYTES`].
fn read_local_capped(path: &PathBuf) -> Option<Arc<[u8]>> {
	let meta = std::fs::metadata(path).ok()?;
	if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_THUMB_BYTES {
		return None;
	}
	std::fs::read(path).ok().map(Arc::from)
}

/// Decodes and downsamples `bytes` into a premultiplied thumbnail bitmap.
fn decode_thumb(bytes: &[u8]) -> Option<PremulBitmap> {
	let format = Format::sniff(bytes)?;
	let bm = if format == Format::Jpeg {
		if let Some(bm) = thumbnail(format, bytes).filter(|b| b.width.max(b.height) >= 120) {
			bm
		} else {
			decode(format, bytes, Limits::EMBEDDED).ok()?
		}
	} else {
		decode(format, bytes, Limits::EMBEDDED).ok()?
	};
	let mut premul = bm.premultiply();
	while premul.width > MAX_THUMB_PX * 2 || premul.height > MAX_THUMB_PX * 2 {
		premul = halve(&premul);
	}
	if premul.width == 0 || premul.height == 0 {
		return None;
	}
	Some(premul)
}

/// Painter for one thumbnail slot.
struct ThumbBox {
	images: ImageMap,
	key:    ThumbKey,
	cover:  bool,
}

impl Painted for ThumbBox {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let Some(uploaded) = self.images.borrow().get(&self.key).copied() else {
			return;
		};
		let Some(image) = cx.image(uploaded.image) else {
			return;
		};
		let box_rect = cx.content;
		if box_rect.w <= 0.0 || box_rect.h <= 0.0 || uploaded.width == 0 || uploaded.height == 0 {
			return;
		}
		let iw = uploaded.width as f32;
		let ih = uploaded.height as f32;
		let sx = box_rect.w / iw;
		let sy = box_rect.h / ih;
		let scale = if self.cover { sx.max(sy) } else { sx.min(sy) };
		let w = iw * scale;
		let h = ih * scale;
		let x = box_rect.x + (box_rect.w - w) * 0.5;
		let y = box_rect.y + (box_rect.h - h) * 0.5;
		let draw_rect = gfx::Rect::new(x, y, w, h);
		let radii = gfx::Radii::all(6.0 * cx.scale.max(1.0) / cx.scale.max(1.0));
		if self.cover {
			cx.scene.push_clip(box_rect, radii);
			cx.scene
				.image(draw_rect, gfx::Radii::ZERO, image, 1.0, gfx::Sampling::Linear);
			cx.scene.pop_clip();
		} else {
			cx.scene
				.image(draw_rect, radii, image, 1.0, gfx::Sampling::Linear);
		}
	}
}
