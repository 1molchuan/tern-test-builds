//! Async thumbnail pipeline for the Files (Explorer) block.
//!
//! Decodes raster images (PNG, JPEG, WebP, GIF, BMP, TIFF, AVIF, PSD, ICO,
//! QOI, etc.) off the UI thread via `stencil-image`, downsamples them with
//! `halve` to a two-scale texture, uploads them
//! into `stencil-ui` as `ImageKey`s, and caches them in a bounded LRU.
//!
//! Works on both local hosts (direct read on the utility worker thread) and
//! remote hosts (bytes fetched through the host's file hub via
//! `file::fetch_range`).

use std::{collections::VecDeque, path::Path, rc::Rc, sync::Arc};

use stencil_hash::HashMap;
use stencil_image::{Format, Limits, PremulBitmap, decode, halve, thumbnail};
use stencil_thread::{Builder, Qos, Wake};
use stencil_ui::{
	Document, ImageKey, NodeId, PaintCx, Painted, RetainedComponent, Signal,
	gfx::{self, ImageData, ImageFormat},
	ui,
};

use super::{PaneContext, model::EntryItem};
use crate::{
	session::{file::FileRef, hosts},
	view::{Tern, defer, file, services::Capability},
};

/// Maximum texture dimension along the long edge, including 2× displays.
const MAX_THUMB_PX: u32 = 512;
/// Maximum file size read for a thumbnail (bytes).
const MAX_THUMB_BYTES: u64 = 16 << 20;
/// Maximum cached GPU thumbnails across all Explorer blocks.
const CACHE_CAP: usize = 384;
/// Maximum in-flight remote byte fetches at once.
const MAX_REMOTE_INFLIGHT: usize = 8;
/// Prefix for `file::fetch_range` keys belonging to Explorer thumbnails.
pub const FETCH_PREFIX: &str = "exp-thumb:";

/// A tile's request lives exactly as long as that file version occupies the
/// retained slot. A virtual row may be rebound before its host effect runs.
pub(super) struct ThumbSlot;

impl RetainedComponent for ThumbSlot {
	type Action = std::convert::Infallible;
	type Props<'a> = (&'a EntryItem, bool);
	type State = ();

	fn mount(doc: &mut Document, parent: NodeId, props: Self::Props<'_>) -> (NodeId, ()) {
		let root = ui!(retain doc, parent => <div class="ex-thumb"/>);
		Self::patch(doc, root, &mut (), props);
		(root, ())
	}

	fn patch(doc: &mut Document, root: NodeId, _: &mut (), (entry, cover): Self::Props<'_>) {
		let meta = entry.has_meta.then_some((entry.mtime, entry.size));
		let context = doc.context::<PaneContext>(root).copied();
		doc.hold_keyed(root, (context, entry.path.clone(), meta, cover), |doc| {
			let lease = Rc::new(());
			let active = Rc::downgrade(&lease);
			let path = entry.path.clone();
			defer(doc, move |app| {
				if active.strong_count() == 0 {
					return;
				}
				// A virtual row may first mount detached. Resolve its pane after
				// placement and transfer the signal subscription with the slot.
				let Some(&PaneContext { id, host }) = app.ui.context::<PaneContext>(root) else {
					return;
				};
				let file = FileRef { host, path };
				let ready = ThumbCache::request(app, id, file, meta);
				// Rebinding also delivers None for a pending replacement. Never
				// clear a ready image when the same signal still owns the slot.
				ready.bind_site::<ThumbSlot>(&mut app.ui, root, move |doc, node, uploaded| {
					doc.toggle_class(node, "has-thumb", uploaded.is_some());
					if let Some(image) = *uploaded {
						doc.set_painted(node, ThumbBox { image, cover });
					} else {
						doc.clear_painted(node);
					}
				});
			});
			lease
		});
	}
}

/// The same allocation follows a read through the hub and decoder. A new
/// version of the same file gets a new allocation, even after an A→B→A change.
enum Job {
	Local(Arc<FileRef>, Option<u64>),
	Bytes(Arc<FileRef>, Arc<[u8]>),
}

struct Decoded {
	file:   Arc<FileRef>,
	bitmap: Option<PremulBitmap>,
}

#[derive(Clone, Copy, PartialEq)]
struct Uploaded {
	image:  ImageKey,
	width:  u32,
	height: u32,
}

struct Thumbnail {
	/// Listing metadata is absent for some remote entries, not a zero-size file.
	meta:  Option<(i64, u64)>,
	ready: Signal<Option<Uploaded>>,
	image: Option<ImageKey>,
}

/// Window-wide file cache. Bindings belong to the slots, not the cache;
/// removing a virtual row automatically unsubscribes its painter.
#[derive(Default)]
pub struct ThumbCache {
	files:   HashMap<Arc<FileRef>, Thumbnail>,
	order:   VecDeque<Arc<FileRef>>,
	waiting: VecDeque<(u64, Arc<FileRef>)>,
	remote:  HashMap<String, (u64, Arc<FileRef>)>,
	next:    u64,
	tx:      Option<flume::Sender<Job>>,
	rx:      Option<flume::Receiver<Decoded>>,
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
					let (file, bytes) = match job {
						Job::Local(file, size) => {
							let bytes = read_local_capped(&file.path, size);
							(file, bytes)
						},
						Job::Bytes(file, bytes) => (file, Some(bytes)),
					};
					let bitmap = bytes.as_deref().and_then(decode_thumb);
					if out_tx.send(Decoded { file, bitmap }).is_err() {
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

	fn current(&self, file: &Arc<FileRef>) -> bool {
		self
			.files
			.get_key_value(file)
			.is_some_and(|(active, _)| Arc::ptr_eq(active, file))
	}

	fn retire(&mut self, doc: &mut Document, owner: NodeId, file: &FileRef) {
		if let Some(old) = self.files.remove(file) {
			old.ready.set(doc, None);
			if let Some(image) = old.image {
				doc.release_image_for(owner, image);
			}
		}
		self.waiting.retain(|(_, f)| f.as_ref() != file);
	}

	fn request(
		app: &mut Tern,
		pane: u64,
		file: FileRef,
		meta: Option<(i64, u64)>,
	) -> Signal<Option<Uploaded>> {
		let owner = app.stage.root();
		let cache = &mut app.explorer.thumbs;
		if let Some((key, existing)) = cache.files.get_key_value(&file) {
			cache.order.retain(|f| f.as_ref() != &file);
			if existing.meta == meta {
				cache.order.push_back(Arc::clone(key));
				return existing.ready.clone();
			}
			cache.retire(&mut app.ui, owner, &file);
		}
		if cache.order.len() >= CACHE_CAP
			&& let Some(old) = cache.order.pop_front()
		{
			cache.retire(&mut app.ui, owner, &old);
		}
		let ready = Signal::new(None);
		let file = Arc::new(file);
		cache.order.push_back(Arc::clone(&file));
		cache
			.files
			.insert(Arc::clone(&file), Thumbnail { meta, ready: ready.clone(), image: None });
		if meta.is_some_and(|(_, size)| size == 0 || size > MAX_THUMB_BYTES) {
			return ready;
		}
		if cache.tx.is_none() {
			let wake = app.service_wake(Capability::Explorer);
			app.explorer.thumbs.ensure_worker(wake);
		}
		if hosts::on_this_machine(file.host) {
			if let Some(tx) = &app.explorer.thumbs.tx {
				let _ = tx.send(Job::Local(file, meta.map(|(_, size)| size)));
			}
		} else {
			app.explorer.thumbs.waiting.push_back((pane, file));
			Self::start_reads(app);
		}
		ready
	}

	fn start_reads(app: &mut Tern) {
		while app.explorer.thumbs.remote.len() < MAX_REMOTE_INFLIGHT {
			let cache = &mut app.explorer.thumbs;
			let Some((pane, file)) = cache.waiting.pop_front() else {
				break;
			};
			cache.next += 1;
			let key = format!("{FETCH_PREFIX}{}", cache.next);
			cache.remote.insert(key.clone(), (pane, Arc::clone(&file)));
			// One byte beyond the limit distinguishes an oversized file
			// without metadata from an exact fit.
			file::fetch_range(app, pane, &file, 0..MAX_THUMB_BYTES + 1, key);
		}
	}

	pub fn poll_remote(app: &mut Tern, pane: u64) {
		let arrived = file::fetched_bytes_under(app, pane, FETCH_PREFIX);
		if arrived.is_empty() {
			return;
		}
		let cache = &mut app.explorer.thumbs;
		for (key, result) in arrived {
			let Some((_, file)) = cache.remote.remove(&key) else {
				continue;
			};
			if let Ok(bytes) = result
				&& cache.current(&file)
				&& !bytes.is_empty()
				&& bytes.len() as u64 <= MAX_THUMB_BYTES
				&& cache.files.get(&file).is_some_and(|entry| {
					entry
						.meta
						.is_none_or(|(_, size)| size == bytes.len() as u64)
				})
				&& let Some(tx) = &cache.tx
			{
				let _ = tx.send(Job::Bytes(file, bytes));
			}
		}
		Self::start_reads(app);
	}

	/// Hub responses are delivered by pane. Move shared reads to another
	/// Explorer if that pane closes; never leave its tickets occupying slots.
	pub(super) fn detach(app: &mut Tern, pane: u64) {
		let next = app
			.session
			.panes
			.iter()
			.find(|p| p.id != pane && p.is_explorer())
			.map(|p| p.id);
		let cache = &mut app.explorer.thumbs;
		let pending = cache
			.remote
			.extract_if(|_, (id, _)| *id == pane)
			.map(|(_, v)| v);
		cache.waiting.extend(pending);
		let mut retired = Vec::new();
		cache.waiting.retain_mut(|(id, file)| {
			if *id != pane {
				return true;
			}
			if !cache
				.files
				.get_key_value(&*file)
				.is_some_and(|(f, _)| Arc::ptr_eq(f, file))
			{
				return false;
			}
			if let Some(next) = next {
				*id = next;
				true
			} else {
				retired.push(Arc::clone(file));
				false
			}
		});
		for file in retired {
			cache.files.remove(&file);
			cache.order.retain(|f| !Arc::ptr_eq(f, &file));
		}
		Self::start_reads(app);
	}

	/// Drain the wake's entire batch. Old generations may still arrive after
	/// a refresh, eviction, or rapid change of directory.
	pub fn poll_decoded(&mut self, doc: &mut Document, owner: NodeId) -> bool {
		let Some(rx) = &self.rx else {
			return false;
		};
		let mut changed = false;
		while let Ok(Decoded { file, bitmap }) = rx.try_recv() {
			let Some(bm) = bitmap else { continue };
			if !self.current(&file) {
				continue;
			}
			let Some(entry) = self.files.get_mut(&file) else {
				continue;
			};
			let image = doc.add_image_for(owner, ImageData {
				width:  bm.width,
				height: bm.height,
				format: ImageFormat::Rgba8Premul,
				bytes:  bm.pixels.iter().flat_map(|px| px.0).collect(),
			});
			entry.image = Some(image);
			entry
				.ready
				.set(doc, Some(Uploaded { image, width: bm.width, height: bm.height }));
			changed = true;
		}
		changed
	}
}

/// Reads a local file up to [`MAX_THUMB_BYTES`].
fn read_local_capped(path: &Path, size: Option<u64>) -> Option<Arc<[u8]>> {
	use std::io::Read;

	let file = std::fs::File::open(path).ok()?;
	let meta = file.metadata().ok()?;
	if !meta.is_file()
		|| meta.len() == 0
		|| meta.len() > MAX_THUMB_BYTES
		|| size.is_some_and(|expected| expected != meta.len())
	{
		return None;
	}
	let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
	file.take(meta.len() + 1).read_to_end(&mut bytes).ok()?;
	(bytes.len() as u64 == meta.len()).then(|| Arc::from(bytes))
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
	while premul.width > MAX_THUMB_PX || premul.height > MAX_THUMB_PX {
		premul = halve(&premul);
	}
	if premul.width == 0 || premul.height == 0 {
		return None;
	}
	Some(premul)
}

/// Painter for one thumbnail slot.
struct ThumbBox {
	image: Uploaded,
	cover: bool,
}

impl Painted for ThumbBox {
	fn paint(&mut self, cx: &mut PaintCx<'_>) {
		let uploaded = self.image;
		let Some(image) = cx.image(uploaded.image) else {
			return;
		};
		let box_rect = cx.content.raw();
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
		let radii = gfx::Radii::all(6.0);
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
