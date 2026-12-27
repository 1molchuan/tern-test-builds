//! The viewer's copy of a shared screen ([`Mirror`]).

use std::fmt;

use parking_lot::Mutex;
use stencil_image::{Format, Limits};

use crate::{
	Rect,
	proto::{Event, Tile, TileData},
};

/// A changed region of the mirror, borrowed for [`Mirror::drain`].
#[derive(Clone, Copy, Debug)]
pub struct Region<'a> {
	/// Where, in frame px.
	pub rect:   Rect,
	/// Bytes from one row to the next.
	pub stride: usize,
	/// Premultiplied (opaque) RGBA rows starting at the region's top-left
	/// pixel: `rect.height` rows of `rect.width` pixels, `stride` apart.
	pub pixels: &'a [u8],
}

/// One update in a [`Mirror::drain_layers`] transaction.
pub enum Layer<'a> {
	/// Changed rows of the persistent base texture.
	Pixels(Region<'a>),
	/// Replace the opaque overlay, or remove it after a tile refresh.
	#[cfg(target_os = "macos")]
	Video(Option<crate::VideoSurface>),
}

/// The viewer's copy of a shared screen.
///
/// [`Event::Frame`]s decode serially outside the pixel lock. The front
/// end takes only the regions that
/// changed ([`Mirror::drain`]), as many frames merged as arrived between two
/// drains.
#[derive(Default)]
pub struct Mirror {
	inner:  Mutex<Inner>,
	decode: Mutex<Decode>,
}

/// The frame and what changed in it, behind the mirror's lock.
#[derive(Default)]
struct Inner {
	/// Frame width (0 before [`Event::Started`]).
	width:       u32,
	/// Frame height.
	height:      u32,
	/// Opaque RGBA rows, `width × 4` bytes apart.
	pixels:      Vec<u8>,
	/// What changed since the last drain, in frame px, inside the frame.
	damage:      Vec<Rect>,
	/// The newest frame decoded.
	seq:         u64,
	generation:  u64,
	drained:     Option<u64>,
	recovery:    Option<u64>,
	failed_keys: u8,
	#[cfg(target_os = "macos")]
	surface:     Option<crate::VideoSurface>,
}

#[derive(Clone, Copy, PartialEq)]
struct Spec {
	generation: u64,
	width:      u32,
	height:     u32,
	seq:        u64,
}

#[derive(Default)]
struct Decode {
	#[cfg(all(test, target_os = "macos"))]
	commit_time: std::time::Duration,
	failed:      bool,
	key:         bool,
	#[cfg(target_os = "macos")]
	surfaces:    bool,
	#[cfg(target_os = "macos")]
	surface:     Option<crate::VideoSurface>,
	#[cfg(target_os = "macos")]
	decoder:     Option<crate::video::Decoder>,
	#[cfg(target_os = "macos")]
	previous:    Option<(u64, u64)>,
	#[cfg(all(test, desktop))]
	pause:       Option<(flume::Sender<()>, flume::Receiver<()>)>,
	rgba:        Vec<u8>,
	patches:     Vec<(Rect, usize)>,
}

/// Damage kept as separate rectangles before the mirror gives up and keeps
/// their bounding box: the regions a drain hands over stay few.
const MAX_REGIONS: usize = 64;

/// The longest side a frame may have (a 16K display): a host claiming more
/// gets an empty mirror rather than the viewer's memory.
const MAX_SIDE: u32 = 16_384;

impl Mirror {
	/// An empty mirror (no frame until [`Event::Started`]).
	pub fn new() -> Self {
		Self::default()
	}

	/// Prefer Metal-compatible video for [`Self::drain_layers`]. Regular
	/// mirrors continue to convert video on the decoding thread.
	#[cfg(target_os = "macos")]
	pub fn with_surfaces() -> Self {
		Self { decode: Mutex::new(Decode { surfaces: true, ..Decode::default() }), ..Self::default() }
	}

	/// Takes one event from the host: [`Event::Started`] sizes the frame and
	/// [`Event::Frame`] decodes into it (`None` back for frames); every event
	/// but frames comes back for the front end, `Started` included. A start
	/// with a side over 16384 px leaves the mirror empty ([`Mirror::size`]
	/// `None`).
	pub fn apply(&self, event: Event) -> Option<Event> {
		self.apply_if(event, || true)
	}

	/// Applies queued work only while its connection is current. The predicate
	/// runs under the pixel lock and must only read an atomic flag or counter.
	pub fn apply_if(&self, event: Event, current: impl Fn() -> bool) -> Option<Event> {
		match event {
			Event::Started { width, height, .. } => {
				let mut next = Inner::default();
				next.start(width, height);
				let mut inner = self.inner.lock();
				if !current() {
					return None;
				}
				next.generation = inner.generation.wrapping_add(1);
				next.seq = inner.seq;
				next.drained = inner.drained;
				std::mem::swap(&mut *inner, &mut next);
				Some(event)
			},
			Event::Frame { seq, tiles } => {
				let _span = tracing::trace_span!("mirror_frame", tiles = tiles.len()).entered();
				#[cfg(feature = "screen-bench")]
				crate::bench::mark("decode", seq, 0);
				let mut decode = self.decode.lock();
				let spec = {
					let inner = self.inner.lock();
					if !current() {
						return None;
					}
					inner.spec(seq)?
				};
				decode.prepare(spec, &tiles);
				#[cfg(feature = "screen-bench")]
				crate::bench::mark("prepared", seq, 0);
				let mut inner = self.inner.lock();
				if current() {
					#[cfg(all(test, target_os = "macos"))]
					let start = std::time::Instant::now();
					inner.commit(spec, &mut decode);
					#[cfg(feature = "screen-bench")]
					crate::bench::mark("commit", seq, 0);
					#[cfg(all(test, target_os = "macos"))]
					{
						decode.commit_time = start.elapsed();
					}
				}
				#[cfg(target_os = "macos")]
				{
					decode.surface = None;
				}
				None
			},
			event => Some(event),
		}
	}

	/// Discards the previous connection's pixels, damage and sequence space.
	pub fn reset(&self) {
		let mut inner = self.inner.lock();
		*inner = Inner { generation: inner.generation.wrapping_add(1), ..Inner::default() };
	}

	/// A rejected video frame needs a new baseline even when drain has no
	/// damage.
	pub fn take_recovery(&self) -> Option<u64> {
		self.inner.lock().recovery.take()
	}

	/// Retry a missing reference with an independent frame. Two failed
	/// IDRs in a row indicate a decoder that cannot consume this stream.
	pub fn take_repair(&self) -> Option<crate::proto::Request> {
		let mut inner = self.inner.lock();
		let seq = inner.recovery.take()?;
		Some(if inner.failed_keys >= 2 {
			crate::proto::Request::Recover(seq)
		} else {
			crate::proto::Request::Keyframe(seq)
		})
	}

	/// Last sequence actually uploaded on this connection.
	pub fn drained(&self) -> Option<u64> {
		self.inner.lock().drained
	}

	/// The frame's size, once started.
	pub fn size(&self) -> Option<[u32; 2]> {
		let inner = self.inner.lock();
		(inner.width > 0 && inner.height > 0).then_some([inner.width, inner.height])
	}

	/// Hands `upload` every region that changed since the last drain (all of
	/// the frame after a start), each with the size of the frame it belongs
	/// to (a front end recreates its texture when that differs), and returns
	/// the newest frame they include, for [`crate::proto::Request::Ack`];
	/// `None`, uploading nothing, when nothing changed.
	pub fn drain(&self, mut upload: impl FnMut([u32; 2], Region<'_>)) -> Option<u64> {
		let mut inner = self.inner.lock();
		#[cfg(target_os = "macos")]
		if let Some(frame) = inner.surface.take() {
			let stride = inner.width as usize * 4;
			if frame.read_into(&mut inner.pixels, stride).is_some() {
				inner.damage(frame.rect());
			} else {
				inner.recovery = Some(inner.seq);
			}
		}
		inner.drain(|size, layer| match layer {
			Layer::Pixels(region) => upload(size, region),
			#[cfg(target_os = "macos")]
			Layer::Video(_) => {},
		})
	}

	/// Consume the base patches and then the current video layer (macOS)
	/// atomically. Return credit only after the caller takes both. Like
	/// [`Self::drain`], the callback must not re-enter the mirror.
	pub fn drain_layers(&self, upload: impl FnMut([u32; 2], Layer<'_>)) -> Option<u64> {
		self.inner.lock().drain(upload)
	}
}

impl Inner {
	fn drain(&mut self, mut upload: impl FnMut([u32; 2], Layer<'_>)) -> Option<u64> {
		#[cfg(target_os = "macos")]
		let video = self.surface.is_some();
		#[cfg(not(target_os = "macos"))]
		let video = false;
		if self.damage.is_empty() && !video {
			return None;
		}
		let mut damage = std::mem::take(&mut self.damage);
		merge(&mut damage);
		let size = [self.width, self.height];
		let stride = self.width as usize * 4;
		for &rect in &damage {
			let start = rect.y as usize * stride + rect.x as usize * 4;
			let end = start + (rect.height as usize - 1) * stride + rect.width as usize * 4;
			upload(size, Layer::Pixels(Region { rect, stride, pixels: &self.pixels[start..end] }));
		}
		// The list's allocation goes back for the next frames.
		damage.clear();
		self.damage = damage;
		#[cfg(target_os = "macos")]
		upload(size, Layer::Video(self.surface.take()));
		self.drained = Some(self.seq);
		self.drained
	}
}

impl fmt::Debug for Mirror {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		let inner = self.inner.lock();
		f.debug_struct("Mirror")
			.field("width", &inner.width)
			.field("height", &inner.height)
			.field("seq", &inner.seq)
			.field("damage", &inner.damage.len())
			.finish()
	}
}

impl Inner {
	/// A new frame of `width × height`, black until tiles arrive, all of it
	/// damaged; empty when a side exceeds [`MAX_SIDE`].
	fn start(&mut self, width: u32, height: u32) {
		let (width, height) = if width > MAX_SIDE || height > MAX_SIDE {
			(0, 0)
		} else {
			(width, height)
		};
		self.width = width;
		self.height = height;
		self.pixels.clear();
		self
			.pixels
			.extend(std::iter::repeat_n([0, 0, 0, 0xff], width as usize * height as usize).flatten());
		self.damage.clear();
		if width > 0 && height > 0 {
			self.damage.push(Rect { x: 0, y: 0, width, height });
		}
	}

	fn spec(&self, seq: u64) -> Option<Spec> {
		(!self.pixels.is_empty() && seq > self.seq).then_some(Spec {
			generation: self.generation,
			width: self.width,
			height: self.height,
			seq,
		})
	}

	fn commit(&mut self, spec: Spec, decode: &mut Decode) {
		if self.spec(spec.seq) != Some(spec) {
			return;
		}
		let stride = self.width as usize * 4;
		for &(r, offset) in &decode.patches {
			let row = r.width as usize * 4;
			let start = r.y as usize * stride + r.x as usize * 4;
			for (dst, src) in self.pixels[start..]
				.chunks_mut(stride)
				.zip(decode.rgba[offset..].chunks_exact(row))
				.take(r.height as usize)
			{
				dst[..row].copy_from_slice(src);
			}
			self.damage(r);
		}
		#[cfg(target_os = "macos")]
		if !decode.failed || decode.surface.is_some() {
			self.surface = decode.surface.take();
		}
		self.seq = spec.seq;
		if decode.failed {
			self.recovery = Some(spec.seq);
			if decode.key {
				self.failed_keys = self.failed_keys.saturating_add(1);
			}
		} else if decode.key {
			self.failed_keys = 0;
			self.recovery = None;
		}
	}

	/// Records `rect` (inside the frame) as changed.
	fn damage(&mut self, rect: Rect) {
		self.damage.push(rect);
		if self.damage.len() > 4 * MAX_REGIONS {
			merge(&mut self.damage);
		}
	}
}

impl Decode {
	fn prepare(&mut self, spec: Spec, tiles: &[Tile]) {
		// The encoder sends disjoint tiles. Bound even overlapping input to
		// one surface and cap metadata separately for tiny rectangles.
		let budget = spec.width as usize * spec.height as usize * 4;
		self.rgba.clear();
		self.patches.clear();
		if self.rgba.capacity() / 4 > budget {
			self.rgba = Vec::new();
		}
		if self.patches.capacity() / 4 > tiles.len().max(4096) {
			self.patches = Vec::new();
		}
		let mut used = 0usize;
		self.failed = false;
		self.key = false;
		#[cfg(target_os = "macos")]
		if self.previous.take() != Some((spec.generation, spec.seq - 1)) {
			self.decoder = None;
		}
		let mut video = false;
		for tile in tiles.iter().take(1 << 18) {
			let r = tile.rect;
			let is_video = if let TileData::H264 { data, key, .. } = &tile.data {
				self.key |= *key;
				if video
					|| !crate::proto::video_size(r)
					|| data.is_empty()
					|| data.len() > crate::proto::MAX_VIDEO_PACKET
				{
					self.failed = true;
					continue;
				}
				true
			} else {
				false
			};
			if r.width == 0
				|| r.height == 0
				|| r.x.checked_add(r.width).is_none_or(|x| x > spec.width)
				|| r.y.checked_add(r.height).is_none_or(|y| y > spec.height)
			{
				self.failed |= is_video;
				continue;
			}
			// Both dimensions are now bounded by MAX_SIDE, even on wasm32.
			let len = r.width as usize * r.height as usize * 4;
			let Some(total) = used.checked_add(len).filter(|&n| n <= budget) else {
				self.failed |= is_video;
				break;
			};
			used = total;
			let offset = self.rgba.len();
			let valid = if is_video {
				video = true;
				#[cfg(target_os = "macos")]
				let success = match crate::video::decode(
					&mut self.decoder,
					tile,
					spec.seq,
					self.surfaces,
					&mut self.rgba,
				) {
					Some(crate::video::Output::Surface(frame)) => {
						self.surface = Some(frame);
						continue;
					},
					Some(crate::video::Output::Pixels) => true,
					None => false,
				};
				#[cfg(not(target_os = "macos"))]
				let success = false;
				self.failed |= !success;
				success
			} else {
				if offset + len > self.rgba.capacity() {
					let target = (self.rgba.capacity() * 2).max(offset + len).min(budget);
					self.rgba.reserve_exact(target - offset);
				}
				self.rgba.resize(offset + len, 0);
				let dst = &mut self.rgba[offset..];
				Self::tile(tile, dst)
			};
			if valid {
				self.patches.push((r, offset));
				#[cfg(all(test, desktop))]
				if let Some((entered, resume)) = self.pause.take() {
					entered.send(()).unwrap();
					resume
						.recv_timeout(std::time::Duration::from_secs(5))
						.unwrap();
				}
			} else {
				self.rgba.truncate(offset);
			}
		}
		#[cfg(target_os = "macos")]
		if video && !self.failed {
			self.previous = Some((spec.generation, spec.seq));
		} else {
			self.decoder = None;
		}
	}

	fn tile(tile: &Tile, dst: &mut [u8]) -> bool {
		let r = tile.rect;
		match &tile.data {
			TileData::H264 { .. } => return false,
			TileData::Solid(color) => {
				let [red, g, b] = color.0;
				dst.as_chunks_mut::<4>().0.fill([red, g, b, 255]);
			},
			TileData::Lz4(bytes) => {
				let decoded = lz4_flex::block::decompress_into(bytes, dst);
				if !matches!(decoded, Ok(n) if n == dst.len()) {
					return false;
				}
				for px in dst.as_chunks_mut::<4>().0 {
					px.swap(0, 2);
					px[3] = 255;
				}
			},
			TileData::Jpeg(bytes) => {
				let limits = Limits {
					side:   r.width.max(r.height),
					pixels: u64::from(r.width) * u64::from(r.height),
				};
				let Ok(bitmap) = stencil_image::decode(Format::Jpeg, bytes, limits) else {
					return false;
				};
				if (bitmap.width, bitmap.height) != (r.width, r.height) {
					return false;
				}
				for (px, rgba) in dst.as_chunks_mut::<4>().0.iter_mut().zip(&bitmap.pixels) {
					let [red, g, b, _] = rgba.0;
					*px = [red, g, b, 255];
				}
			},
		}
		true
	}
}

/// Merges `damage` (rectangles inside one frame) into fewer that cover the
/// same pixels: runs of rectangles side by side on the same rows, then
/// stacks of equal columns; their bounding box when that wastes little or
/// too many remain.
fn merge(damage: &mut Vec<Rect>) {
	let right = |r: &Rect| r.x + r.width;
	let bottom = |r: &Rect| r.y + r.height;
	// Side by side (or overlapping) on the same rows.
	damage.sort_unstable_by_key(|r| (r.y, r.height, r.x));
	damage.dedup_by(|next, run| {
		let joins = next.y == run.y && next.height == run.height && next.x <= right(run);
		if joins {
			run.width = right(run).max(right(next)) - run.x;
		}
		joins
	});
	// Stacked (or overlapping) over the same columns.
	damage.sort_unstable_by_key(|r| (r.x, r.width, r.y));
	damage.dedup_by(|next, run| {
		let joins = next.x == run.x && next.width == run.width && next.y <= bottom(run);
		if joins {
			run.height = bottom(run).max(bottom(next)) - run.y;
		}
		joins
	});
	if damage.len() <= 1 {
		return;
	}
	let x = damage.iter().map(|r| r.x).min().unwrap_or(0);
	let y = damage.iter().map(|r| r.y).min().unwrap_or(0);
	let bounds = Rect {
		x,
		y,
		width: damage.iter().map(right).max().unwrap_or(0) - x,
		height: damage.iter().map(bottom).max().unwrap_or(0) - y,
	};
	let area = |r: &Rect| u64::from(r.width) * u64::from(r.height);
	let covered: u64 = damage.iter().map(area).sum();
	// Uploading a quarter more than changed beats many small uploads.
	if damage.len() > MAX_REGIONS || area(&bounds) * 4 <= covered * 5 {
		damage.clear();
		damage.push(bounds);
	}
}

#[cfg(test)]
mod tests {
	use stencil_color::{Rgb8, Rgba8};

	use super::*;
	use crate::Display;

	#[test]
	fn oversized_video_is_rejected_before_allocating_a_patch() {
		let mirror = Mirror::new();
		mirror.apply(started(4160, 256));
		mirror.apply(Event::Frame {
			seq:   1,
			tiles: vec![Tile {
				rect: Rect { x: 0, y: 0, width: 4160, height: 256 },
				data: TileData::H264 { generation: 1, key: true, data: vec![1] },
			}],
		});
		assert_eq!(mirror.take_recovery(), Some(1));
		assert!(mirror.decode.lock().rgba.is_empty());
	}

	#[test]
	fn broken_idrs_fall_back_until_restart() {
		use crate::proto::Request;
		let mirror = Mirror::new();
		mirror.apply(started(640, 384));
		let bad_key = |seq| Event::Frame {
			seq,
			tiles: vec![Tile {
				rect: Rect { x: 0, y: 0, width: 640, height: 384 },
				data: TileData::H264 { generation: seq, key: true, data: vec![0] },
			}],
		};
		mirror.apply(bad_key(1));
		assert_eq!(mirror.take_repair(), Some(Request::Keyframe(1)));
		mirror.apply(bad_key(2));
		assert_eq!(mirror.take_repair(), Some(Request::Recover(2)));
		mirror.reset();
		mirror.apply(started(640, 384));
		mirror.apply(bad_key(1));
		assert_eq!(mirror.take_repair(), Some(Request::Keyframe(1)));
	}

	#[test]
	fn missing_video_reference_requests_recovery_and_reset_clears_it() {
		let mirror = Mirror::new();
		mirror.apply(started(640, 384));
		let delta = |seq| Event::Frame {
			seq,
			tiles: vec![Tile {
				rect: Rect { x: 0, y: 0, width: 640, height: 384 },
				data: TileData::H264 { generation: 1, key: false, data: vec![1] },
			}],
		};
		mirror.apply(delta(2));
		assert_eq!(mirror.take_repair(), Some(crate::proto::Request::Keyframe(2)));
		mirror.apply(delta(1));
		assert_eq!(mirror.take_recovery(), None);
		mirror.apply(delta(3));
		mirror.reset();
		assert_eq!(mirror.take_recovery(), None);
	}
	#[cfg(target_os = "macos")]
	#[test]
	fn moving_video_and_lossless_sidebar() {
		use std::time::{Duration, Instant};

		use crate::{
			proto::{Codec, Quality},
			stream::Stream,
		};
		fn cpu() -> Duration {
			let mut usage = std::mem::MaybeUninit::uninit();
			// SAFETY: getrusage initializes the entire output on success.
			let u = unsafe {
				assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
				usage.assume_init()
			};
			Duration::from_secs((u.ru_utime.tv_sec + u.ru_stime.tv_sec) as u64)
				+ Duration::from_micros((u.ru_utime.tv_usec + u.ru_stime.tv_usec) as u64)
		}
		let mut baseline = 0;
		let mut delta = None;
		let mut key_frame = None;
		let (w, h) = (1344, 704);
		for codec in [Codec::Jpeg, Codec::H264] {
			let quality = Quality { codec, ..Quality::LOSSY };
			let mut stream = Stream::new();
			stream.start(w, h, None);
			stream.src.resize((w * h * 4) as usize, 255);
			stream.took();
			let mirror = Mirror::new();
			mirror.apply(started(w, h));
			let (mut bytes, mut video) = (0, 0);
			let layered = Mirror::with_surfaces();
			layered.apply(started(w, h));
			let mut surface_time = Duration::ZERO;
			let mut surface_cpu = Duration::ZERO;
			let mut surface_commit = Duration::ZERO;
			let mut held = None;
			let mut warmup = 0usize;
			let mut commit = Duration::ZERO;
			let mut submit = Duration::ZERO;
			let mut first = Duration::ZERO;
			let mut first_submit = Duration::ZERO;
			let (mut enc, mut dec, mut host, mut viewer, mut copy) =
				(Duration::ZERO, Duration::ZERO, Duration::ZERO, Duration::ZERO, Duration::ZERO);
			for seq in 2..=63u64 {
				for (i, p) in stream.src.as_chunks_mut::<4>().0.iter_mut().enumerate() {
					let x = i as u32 % w;
					let y = i as u32 / w;
					if x < 1280 {
						let t = x + seq as u32 * 4;
						let v = (t.wrapping_mul(y + 17) ^ ((t / 64 + y / 64) * 37)) as u8;
						p[0] = v / 2;
						p[1] = v;
						p[2] = v / 2 + 100;
					} else {
						p[0] = seq as u8;
					}
				}
				stream.damage.mark_all();
				let start = Instant::now();
				let before = cpu();
				let mut tiles = stream.frame(quality, seq);
				if seq >= 4 {
					submit += start.elapsed();
					if seq == 4 {
						first_submit = submit;
					}
				}
				if let Some(pending) = stream.pending.take() {
					let tile = pending
						.output
						.recv_deadline(pending.deadline)
						.expect("VT callback");
					if let Some(tile) = tile {
						stream.accept_video(&tile);
						tiles.push(tile);
					} else if seq != 4 {
						panic!("video failed mid-stream");
					}
				}
				if seq == 4 {
					first = start.elapsed();
				}
				let elapsed = cpu().checked_sub(before).unwrap();
				if seq >= 4 {
					enc += start.elapsed();
					host += elapsed;
				}
				if codec == Codec::H264 && seq == 4 {
					key_frame = tiles
						.iter()
						.find(|t| matches!(t.data, TileData::H264 { key: true, .. }))
						.cloned();
					assert!(tiles.iter().any(|t| matches!(t.data, TileData::Solid(_))));
				}
				if codec == Codec::H264 && seq == 5 {
					delta = tiles
						.iter()
						.find(|t| matches!(t.data, TileData::H264 { .. }))
						.cloned();
					assert!(tiles.iter().any(|t| matches!(t.data, TileData::H264 {
						key: false,
						generation: 4,
						..
					})));
				}
				let event = Event::Frame { seq, tiles };
				let mut wire = Vec::new();
				event.encode(&mut wire);
				if seq >= 4 {
					bytes += wire.len();
				} else {
					warmup += wire.len();
				}
				let event = Event::decode(&wire).unwrap();
				let replay = event.clone();
				let start = Instant::now();
				let before = cpu();
				mirror.apply(event);
				let elapsed = cpu().checked_sub(before).unwrap();
				if seq >= 4 {
					dec += start.elapsed();
					viewer += elapsed;
					commit += mirror.decode.lock().commit_time;
				}
				if let Some(decoder) = &mirror.decode.lock().decoder {
					video += 1;
					copy += decoder.readback;
				}
				if codec == Codec::H264 && seq == 4 && video == 0 {
					tracing::info!(recovery = ?mirror.take_recovery(), "VideoToolbox unavailable");
					return;
				}
				assert_eq!(mirror.take_recovery(), None);
				assert_eq!(mirror.drain(|_, _| {}), Some(seq));
				if video > 0 {
					let before = cpu();
					let start = Instant::now();
					layered.apply(replay);
					surface_time += start.elapsed();
					surface_cpu += cpu().checked_sub(before).unwrap();
					surface_commit += layered.decode.lock().commit_time;
					assert_ne!(layered.drained(), Some(seq));
					let shown = layered.drain_layers(|_, layer| match layer {
						Layer::Pixels(region) => {
							if seq > 4 {
								assert!(region.rect.x >= 1280);
							}
						},
						Layer::Video(frame) => held = frame,
					});
					assert_eq!(shown, Some(seq));
					assert_eq!(layered.drained(), shown);
					assert_eq!(layered.drain_layers(|_, _| panic!()), None);
					if seq == 4 && held.is_none() {
						assert_eq!(layered.inner.lock().pixels, mirror.inner.lock().pixels);
						tracing::info!("VideoToolbox only supplied CPU-readable buffers");
						return;
					}
					let frame = held.as_ref().expect("expected IOSurface");
					assert_eq!(frame.rect(), Rect { x: 0, y: 0, width: 1280, height: h });
					assert_eq!(frame.surface().width(), 1280);
					assert_eq!(layered.decode.lock().decoder.as_ref().unwrap().readback, Duration::ZERO);
					if seq == 4 || seq == 63 {
						let mut composed = layered.inner.lock().pixels.clone();
						frame.read_into(&mut composed, w as usize * 4).unwrap();
						assert_eq!(composed, mirror.inner.lock().pixels);
					}
				}
				let inner = mirror.inner.lock();
				if video > 0 {
					let mean = inner
						.pixels
						.as_chunks::<4>()
						.0
						.iter()
						.take(1280)
						.map(|p| u32::from(p[0]))
						.sum::<u32>()
						/ 1280;
					assert!((120..205).contains(&mean));
				}
				assert_eq!(&inner.pixels[1280 * 4..1280 * 4 + 4], &[255, 255, seq as u8, 255]);
			}
			tracing::info!(
				?codec, bytes, video, ?submit, ?first_submit, ?first, ?enc, ?dec, host_cpu = ?host, viewer_cpu = ?viewer,
				readback = ?copy, ?commit, warmup, "synthetic screen motion"
			);
			if codec == Codec::Jpeg {
				baseline = bytes;
				continue;
			}
			assert_eq!(video, 60);
			assert!(warmup < 5_500_000, "warmup {warmup} bytes");
			tracing::info!(?surface_time, ?surface_cpu, ?surface_commit, "layered video");
			assert!(bytes < baseline);
			assert!(stream.video_active());
			check_surface_transitions(w, h, key_frame.as_ref().unwrap(), delta.as_ref().unwrap());
			let mut stale = delta.take().unwrap();
			let restarted = Mirror::new();
			restarted.apply(started(w, h));
			restarted.apply(Event::Frame { seq: 4, tiles: vec![key_frame.take().unwrap()] });
			assert_eq!(restarted.take_recovery(), None);
			restarted.apply(started(w, h));
			restarted.apply(Event::Frame { seq: 5, tiles: vec![stale.clone()] });
			assert_eq!(restarted.take_recovery(), Some(5));
			let TileData::H264 { generation, .. } = &mut stale.data else {
				unreachable!()
			};
			*generation = 3;
			mirror.apply(Event::Frame { seq: 64, tiles: vec![stale] });
			assert_eq!(mirror.take_recovery(), Some(64));
			assert!(stream.idle_refresh().is_some());
			let tiles = stream.frame(quality, 65);
			assert!(
				tiles
					.iter()
					.all(|t| matches!(t.data, TileData::Lz4(_) | TileData::Solid(_)))
			);
			assert!(!stream.video_active());
			let refresh = Event::Frame { seq: 65, tiles };
			let mut wire = Vec::new();
			refresh.encode(&mut wire);
			tracing::info!(bytes = wire.len(), "idle lossless refresh");
			layered.apply(refresh.clone());
			assert_eq!(
				layered.drain_layers(|_, layer| {
					if let Layer::Video(frame) = layer {
						held = frame;
					}
				}),
				Some(65)
			);
			assert!(held.is_none());
			mirror.apply(refresh);
			assert_eq!(layered.inner.lock().pixels, mirror.inner.lock().pixels);
			assert!(
				mirror
					.inner
					.lock()
					.pixels
					.as_chunks::<4>()
					.0
					.iter()
					.zip(stream.src.as_chunks::<4>().0)
					.all(|(a, b)| *a == [b[2], b[1], b[0], 255])
			);
			// A forced full refresh must sever the reference chain, even if
			// the previous IDR completed before its result was discarded.
			for seq in 67..=71 {
				for g in stream.src.iter_mut().skip(1).step_by(4) {
					*g ^= 1;
				}
				stream.damage.mark_all();
				stream.frame(quality, seq);
				if seq == 68 {
					assert!(stream.pending.is_some());
					stream.refresh();
					assert!(stream.pending.is_none());
				}
			}
			let pending = stream.pending.take().expect("new video generation");
			let tile = pending
				.output
				.recv_deadline(pending.deadline)
				.unwrap()
				.unwrap();
			assert!(matches!(tile.data, TileData::H264 { key: true, generation: 71, .. }));
		}
	}

	#[cfg(target_os = "macos")]
	fn check_surface_transitions(w: u32, h: u32, key_frame: &Tile, delta: &Tile) {
		let restarted = Mirror::with_surfaces();
		restarted.apply(started(w, h));
		let key = Event::Frame { seq: 4, tiles: vec![key_frame.clone()] };
		restarted.apply(key.clone());
		restarted.apply(Event::Frame { seq: 5, tiles: vec![delta.clone()] });
		restarted.apply(key.clone());
		assert_eq!(restarted.drained(), None);
		assert_eq!(
			restarted.drain_layers(|_, layer| {
				if let Layer::Video(frame) = layer {
					assert!(frame.is_some());
				}
			}),
			Some(5)
		);
		restarted.reset();
		restarted.apply(started(w, h));
		restarted.drain_layers(|_, _| {});
		restarted.apply(key);
		assert_eq!(
			restarted.drain_layers(|_, layer| {
				assert!(matches!(layer, Layer::Video(Some(_))));
			}),
			Some(4)
		);
		restarted.apply(Event::Frame { seq: 5, tiles: vec![delta.clone()] });
		restarted.apply(started(1, 1));
		assert_eq!(
			restarted.drain_layers(|_, layer| assert!(!matches!(layer, Layer::Video(Some(_))))),
			Some(5)
		);
		// An import failure supplies this frame and moves subsequent
		// deltas back to worker-side readback without losing the reference.
		let fallback = Mirror::with_surfaces();
		fallback.apply(started(w, h));
		fallback.apply(Event::Frame { seq: 4, tiles: vec![key_frame.clone()] });
		fallback.drain_layers(|_, layer| {
			if let Layer::Video(Some(image)) = layer {
				assert_eq!(image.fallback_rgba().unwrap().len(), 1280 * h as usize * 4);
			}
		});
		fallback.apply(Event::Frame { seq: 5, tiles: vec![delta.clone()] });
		assert_eq!(
			fallback.drain_layers(|_, layer| assert!(!matches!(layer, Layer::Video(Some(_))))),
			Some(5)
		);
		assert_eq!(fallback.take_recovery(), None);
	}

	fn started(width: u32, height: u32) -> Event {
		Event::Started { display: Display::default(), width, height }
	}

	fn solid(x: u32, y: u32, width: u32, height: u32, rgb: [u8; 3]) -> Tile {
		Tile { rect: Rect { x, y, width, height }, data: TileData::Solid(Rgb8(rgb)) }
	}

	/// The mirror's pixels, by draining all of it into a canvas.
	fn canvas(mirror: &Mirror, canvas: &mut Vec<u8>) -> (Vec<Rect>, Option<u64>) {
		let mut regions = vec![];
		let seq = mirror.drain(|[w, h], region| {
			canvas.resize(w as usize * h as usize * 4, 0);
			let r = region.rect;
			assert!(r.x + r.width <= w && r.y + r.height <= h, "{r:?} leaves the frame");
			for row in 0..r.height as usize {
				let src = &region.pixels[row * region.stride..][..r.width as usize * 4];
				let at = ((r.y as usize + row) * w as usize + r.x as usize) * 4;
				canvas[at..at + src.len()].copy_from_slice(src);
			}
			regions.push(r);
		});
		(regions, seq)
	}

	#[test]
	fn stale_and_duplicate_frames_cannot_change_pixels_or_damage() {
		let mirror = Mirror::new();
		mirror.apply(started(1, 1));
		for seq in [10, 9, 10] {
			mirror.apply(Event::Frame { seq, tiles: vec![solid(0, 0, 1, 1, [seq as u8; 3])] });
		}
		let mut pixels = vec![];
		assert_eq!(canvas(&mirror, &mut pixels).1, Some(10));
		assert_eq!(pixels, [10, 10, 10, 255]);
		for seq in [10, 9] {
			mirror.apply(Event::Frame { seq, tiles: vec![solid(0, 0, 1, 1, [1; 3])] });
			assert_eq!(canvas(&mirror, &mut pixels).1, None);
		}
	}

	#[cfg(desktop)]
	#[test]
	fn drain_during_decode_sees_only_complete_frames() {
		use std::{sync::Arc, time::Duration};

		use stencil_thread::{Builder, Qos};
		let mirror = Arc::new(Mirror::new());
		mirror.apply(started(2, 1));
		mirror.apply(Event::Frame { seq: 1, tiles: vec![solid(0, 0, 2, 1, [3; 3])] });
		let (entered, wait) = flume::bounded(1);
		let (resume, go) = flume::bounded(1);
		mirror.decode.lock().pause = Some((entered, go));
		let worker = mirror.clone();
		let task = Builder::new("mirror-test", Qos::User)
			.spawn(move || {
				worker.apply(Event::Frame {
					seq:   2,
					tiles: vec![solid(0, 0, 1, 1, [1; 3]), solid(1, 0, 1, 1, [2; 3])],
				});
			})
			.unwrap();
		wait.recv_timeout(Duration::from_secs(5)).unwrap();
		let mut pixels = vec![];
		assert_eq!(canvas(&mirror, &mut pixels).1, Some(1));
		assert_eq!(pixels, [3, 3, 3, 255, 3, 3, 3, 255]);
		resume.send(()).unwrap();
		task.join().unwrap();
		assert_eq!(mirror.drained(), Some(1));
		assert_eq!(canvas(&mirror, &mut pixels).1, Some(2));
		assert_eq!(pixels, [1, 1, 1, 255, 2, 2, 2, 255]);
	}

	#[test]
	fn start_invalidates_delayed_decode_and_reset_restarts_sequence() {
		let mirror = Mirror::new();
		mirror.apply(started(1, 1));
		let frame = |seq| Event::Frame { seq, tiles: vec![solid(0, 0, 1, 1, [7; 3])] };
		mirror.apply(frame(100));
		let spec = mirror.inner.lock().spec(101).unwrap();
		let mut decode = Decode::default();
		decode.prepare(spec, &[solid(0, 0, 1, 1, [2; 3])]);
		mirror.apply(started(1, 1));
		mirror.inner.lock().commit(spec, &mut decode);
		let mut pixels = vec![];
		assert_eq!(canvas(&mirror, &mut pixels).1, Some(100));
		assert_eq!(pixels, [0, 0, 0, 255]);
		mirror.apply(frame(102));
		mirror.reset();
		assert_eq!(canvas(&mirror, &mut pixels).1, None);
		mirror.apply(started(1, 1));
		mirror.apply(frame(1));
		assert_eq!(canvas(&mirror, &mut pixels).1, Some(1));
		assert_eq!(pixels, [7, 7, 7, 255]);
	}

	#[test]
	fn frames_before_a_start_are_ignored() {
		let mirror = Mirror::new();
		assert_eq!(
			mirror.apply(Event::Frame { seq: 1, tiles: vec![solid(0, 0, 4, 4, [9; 3])] }),
			None
		);
		assert_eq!(mirror.size(), None);
		assert_eq!(mirror.drain(|_, _| panic!("nothing to upload")), None);
	}

	#[test]
	fn a_start_uploads_the_whole_black_frame() {
		let mirror = Mirror::new();
		let event = started(100, 50);
		assert_eq!(mirror.apply(event.clone()), Some(event));
		assert_eq!(mirror.size(), Some([100, 50]));
		let mut pixels = vec![];
		let (regions, seq) = canvas(&mirror, &mut pixels);
		assert_eq!(regions, [Rect { x: 0, y: 0, width: 100, height: 50 }]);
		assert_eq!(seq, Some(0));
		assert!(
			pixels
				.as_chunks::<4>()
				.0
				.iter()
				.all(|px| px == &[0, 0, 0, 0xff])
		);
		assert_eq!(mirror.drain(|_, _| panic!("nothing changed")), None);
	}

	#[test]
	fn tiles_decode_in_place() {
		let mirror = Mirror::new();
		mirror.apply(started(128, 64));
		// LZ4: BGRX in, RGBA out; the X byte is ignored.
		let bgrx: Vec<u8> = (0..64 * 64).flat_map(|i| [i as u8, 7, 200, 0]).collect();
		let lz4 = Tile {
			rect: Rect { x: 64, y: 0, width: 64, height: 64 },
			data: TileData::Lz4(lz4_flex::block::compress(&bgrx)),
		};
		// JPEG: a flat gray survives exactly.
		let gray = vec![Rgba8([128, 128, 128, 255]); 16 * 8];
		let mut jpeg = vec![];
		stencil_image::encode_jpeg(16, 8, &gray, 90, &mut jpeg).expect("encode");
		let jpeg =
			Tile { rect: Rect { x: 0, y: 8, width: 16, height: 8 }, data: TileData::Jpeg(jpeg) };
		mirror.apply(Event::Frame {
			seq:   3,
			tiles: vec![solid(0, 0, 64, 8, [10, 20, 30]), lz4, jpeg],
		});
		let mut pixels = vec![];
		let (_, seq) = canvas(&mirror, &mut pixels);
		assert_eq!(seq, Some(3));
		let px = |x: usize, y: usize| &pixels[(y * 128 + x) * 4..][..4];
		assert_eq!(px(5, 5), [10, 20, 30, 0xff]);
		assert_eq!(px(64 + 3, 1), [200, 7, (64 + 3) as u8, 0xff]);
		for y in 8..16 {
			for x in 0..16 {
				let p = px(x, y);
				assert!(p[..3].iter().all(|&c| c.abs_diff(128) <= 2), "{p:?}");
				assert_eq!(p[3], 0xff);
			}
		}
	}

	#[test]
	fn bad_tiles_are_skipped() {
		let mirror = Mirror::new();
		mirror.apply(started(64, 64));
		mirror.drain(|_, _| {});
		mirror.apply(Event::Frame {
			seq:   2,
			tiles: vec![
				solid(60, 0, 8, 8, [1; 3]),
				solid(0, 0, 0, 8, [1; 3]),
				Tile {
					rect: Rect { x: 0, y: 0, width: 8, height: 8 },
					data: TileData::Lz4(lz4_flex::block::compress(&[0; 16])),
				},
				Tile {
					rect: Rect { x: 0, y: 0, width: 8, height: 8 },
					data: TileData::Jpeg(vec![1, 2]),
				},
			],
		});
		assert_eq!(mirror.drain(|_, _| panic!("nothing decoded")), None);
	}

	#[test]
	fn drained_regions_merge_and_stay_inside() {
		let mirror = Mirror::new();
		mirror.apply(started(300, 200));
		mirror.drain(|_, _| {});
		// A 2 × 2 block of tiles (the edge ones clipped), twice, plus one far
		// away.
		let block = vec![
			solid(256, 128, 44, 64, [1; 3]),
			solid(192, 128, 64, 64, [2; 3]),
			solid(192, 192, 64, 8, [3; 3]),
			solid(256, 192, 44, 8, [4; 3]),
		];
		mirror.apply(Event::Frame { seq: 4, tiles: block.clone() });
		mirror.apply(Event::Frame { seq: 5, tiles: block });
		mirror.apply(Event::Frame { seq: 6, tiles: vec![solid(0, 0, 8, 8, [5; 3])] });
		let mut pixels = vec![];
		let (mut regions, seq) = canvas(&mirror, &mut pixels);
		regions.sort_unstable_by_key(|r| (r.y, r.x));
		assert_eq!(seq, Some(6));
		assert_eq!(regions, [Rect { x: 0, y: 0, width: 8, height: 8 }, Rect {
			x:      192,
			y:      128,
			width:  108,
			height: 72,
		}]);
	}

	#[test]
	fn a_new_start_replaces_the_frame() {
		let mirror = Mirror::new();
		mirror.apply(started(64, 64));
		mirror.apply(Event::Frame { seq: 1, tiles: vec![solid(0, 0, 64, 64, [9; 3])] });
		mirror.apply(started(32, 16));
		let mut sizes = vec![];
		mirror.drain(|size, region| sizes.push((size, region.rect)));
		assert_eq!(sizes, [([32, 16], Rect { x: 0, y: 0, width: 32, height: 16 })]);
	}
}
