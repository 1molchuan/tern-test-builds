//! One tile-aligned H.264 region per frame. The first IDR's frame
//! sequence names the generation, so dropped encode jobs need no counters.
use std::{
	ffi::c_void,
	ptr::NonNull,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
	time::{Duration, Instant},
};

use block2::{Block, RcBlock};
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
	CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
	CVPixelBufferGetIOSurface, CVPixelBufferGetPixelFormatType, CVPixelBufferGetWidth,
	CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
	kCVPixelFormatType_32BGRA,
};
use objc2_io_surface::IOSurfaceRef;

use crate::{
	Rect,
	proto::{Codec, MAX_VIDEO_PACKET, Quality, Tile, TileData, video_size},
	stream::TILE,
};

const IDLE: Duration = Duration::from_millis(250);

pub fn supported_decoder() -> bool {
	// SAFETY: This query takes a four-character codec identifier by value.
	unsafe { VTIsHardwareDecodeSupported(u32::from_be_bytes(*b"avc1")) }
}

unsafe extern "C" {
	fn VTIsHardwareDecodeSupported(codec: u32) -> bool;
	fn screen_encoder_new(w: u32, h: u32, bps: u32) -> *mut c_void;
	fn screen_encoder_free(s: *mut c_void);
	fn screen_encode(
		s: *mut c_void,
		src: *const u8,
		stride: usize,
		w: u32,
		h: u32,
		done: &Block<dyn Fn(*mut c_void)>,
	) -> bool;
	fn screen_packet(sample: *mut c_void, out: *mut u8, cap: usize, key: *mut u8) -> usize;
	fn screen_decoder_new(
		w: u32,
		h: u32,
		surfaces: bool,
		sps: *const u8,
		a: usize,
		pps: *const u8,
		b: usize,
	) -> *mut c_void;
	fn screen_decoder_free(s: *mut c_void);
	fn screen_decode(s: *mut c_void, bytes: *const u8, len: usize) -> *mut CVPixelBuffer;
}

struct Encoder {
	session:    NonNull<c_void>,
	rect:       Rect,
	generation: u64,
	bps:        u32,
}
// SAFETY: Only the serial worker submits. The copied block owns its
// sender and metadata and never accesses the Encoder or Stream.
unsafe impl Send for Encoder {}

impl Encoder {
	fn new(rect: Rect, bps: u32) -> Option<Self> {
		// SAFETY: region checked the dimensions and bitrate is bounded.
		let session = NonNull::new(unsafe { screen_encoder_new(rect.width, rect.height, bps) })?;
		Some(Self { session, rect, generation: 0, bps })
	}
}

impl Drop for Encoder {
	fn drop(&mut self) {
		// SAFETY: Sole owner of this live compression session.
		unsafe { screen_encoder_free(self.session.as_ptr()) }
	}
}

/// Per-submission channel. Dropping it makes even a late IDR harmless
/// when an unpublished sequence number is reused.
pub struct Pending {
	pub output:   flume::Receiver<Option<Tile>>,
	pub deadline: Instant,
}

#[derive(Default)]
pub struct Motion {
	candidate:     Option<Rect>,
	deferred:      Option<Rect>,
	probe_refresh: bool,
	pub keyframe:  Option<Rect>,
	last:          Option<Instant>,
	encoder:       Option<Encoder>,
	preparing:     Option<flume::Receiver<Option<Encoder>>>,
	failed:        bool,
	restore:       bool,
}

// Text can have dozens of antialiasing shades on a single scanline.
// Require both varied colours and frequent transitions on several lines.
fn textured(r: Rect, frame: &[u8], stride: usize) -> bool {
	let mut rich = 0;
	for y in [8, 24, 40, 56] {
		let start = (r.y + y) as usize * stride + r.x as usize * 4;
		let mut colors = 0u64;
		let mut transitions = 0;
		let mut previous = None;
		for &[b, g, red, _] in frame[start..start + TILE as usize * 4].as_chunks::<4>().0 {
			let color = g ^ b.rotate_left(2) ^ red.rotate_left(4);
			colors |= 1 << (color & 63);
			transitions += usize::from(previous != Some(color));
			previous = Some(color);
		}
		if colors.count_ones() >= 16 && transitions >= 36 {
			rich += 1;
			if rich == 3 {
				return true;
			}
		}
	}
	false
}

// Largest all-textured rectangle in a row-major damage grid. Each column
// enters and leaves the monotone stack once per row, even with many islands.
fn region(rects: &[Rect], frame: &[u8], stride: usize, current: Option<Rect>) -> Option<Rect> {
	let cols = stride / (4 * TILE as usize);
	let mut heights = vec![0u32; cols + 1];
	let mut stack = Vec::with_capacity(cols);
	let mut best = None;
	let mut area = 0;
	let mut covered = 0;
	let mut protected = false;
	let mut bottom = 0;
	for row in rects.chunk_by(|a, b| a.y == b.y) {
		let y = row[0].y;
		if bottom != y {
			heights.fill(0);
		}
		bottom = y + TILE;
		let mut next = 0;
		for &r in row {
			if r.width != TILE || r.height != TILE {
				continue;
			}
			let col = (r.x / TILE) as usize;
			heights[next..col].fill(0);
			next = col + 1;
			let rich = textured(r, frame, stride);
			if current.is_some_and(|old| inside(r, old)) {
				protected |= !rich;
				covered += TILE * TILE;
			}
			heights[col] = if rich { heights[col] + TILE } else { 0 };
		}
		heights[next..].fill(0);
		for (col, &height) in heights.iter().enumerate() {
			let mut left = col;
			while let Some((start, h)) = stack.pop_if(|&mut (_, h)| h > height) {
				left = start;
				let width = (col - start) as u32 * TILE;
				let block = Rect { x: start as u32 * TILE, y: bottom - h, width, height: h };
				if video_size(block) && width * h > area {
					best = Some(block);
					area = width * h;
				}
			}
			if height > 0 && stack.last().is_none_or(|&(_, h)| h < height) {
				stack.push((left, height));
			}
		}
	}
	// Keep the incumbent through small holes and competing regions of
	// similar size. Never bridge a changed text tile.
	if let Some(old) = current {
		let pixels = old.width * old.height;
		if !protected && covered * 4 >= pixels * 3 && area * 4 <= pixels * 5 {
			return Some(old);
		}
	}
	best
}

impl Motion {
	pub const fn accept(&mut self, tile: &Tile) {
		if let TileData::H264 { generation, .. } = tile.data
			&& let Some(encoder) = &mut self.encoder
		{
			encoder.generation = generation;
		}
	}

	pub fn fail(&mut self) {
		self.failed = true;
		tracing::debug!("Hardware video unavailable, resuming tiles");
	}

	pub fn reset(&mut self) {
		// A discarded generation still leaves lossy pixels at the viewer.
		let restore = self.needs_restore();
		*self = Self { restore, probe_refresh: !restore, ..Self::default() };
	}

	pub const fn needs_restore(&self) -> bool {
		self.restore || self.active() || self.deferred.is_some()
	}

	pub const fn active(&self) -> bool {
		self.encoder.is_some()
	}

	pub const fn failed(&self) -> bool {
		self.failed
	}

	pub fn deadline(&self) -> Option<Instant> {
		if self.deferred.is_some() {
			// Allow two capture ticks for confirmation, then flush a still image.
			return self.last.map(|t| t + Duration::from_millis(33));
		}
		if self.encoder.is_none() && self.preparing.is_none() {
			return None;
		}
		self.last.map(|t| t + IDLE)
	}

	/// Keep the candidate in the comparison buffer so only a second real
	/// change can confirm motion. The viewer still needs these pixels if
	/// the next update doesn't replace them with an IDR.
	pub fn defer_candidate(&mut self, mut tiles: Vec<Tile>, quality: Quality) -> Vec<Tile> {
		if let Some(r) = self.candidate
			&& self.preparing.is_some()
			&& crate::server::costly_candidate(&tiles, quality)
		{
			tiles.retain(|tile| !inside(tile.rect, r));
			self.deferred = Some(r);
		}
		tiles
	}

	pub fn update(
		&mut self,
		frame: &[u8],
		stride: usize,
		rects: &mut Vec<Rect>,
		quality: Quality,
		seq: u64,
		full: bool,
	) -> Option<Pending> {
		self.restore = false;
		let old = self.encoder.as_ref().map(|e| e.rect);
		let deferred = self.deferred.take();
		// A codec upgrade can coincide with the first motion capture.
		// Initial baselines and video repairs still cover the whole display.
		let probe = std::mem::take(&mut self.probe_refresh);
		let now = Instant::now();
		let repair = self.keyframe.take();
		let next = if let Some(r) = repair {
			// A full baseline includes static UI. Only the published video
			// rectangle can be restarted, and only while still textured.
			rects
				.iter()
				.filter(|&&cell| inside(cell, r))
				.all(|&cell| textured(cell, frame, stride))
				.then_some(r)
		} else if quality.codec == Codec::H264 && (!full || probe) && !self.failed {
			region(rects, frame, stride, self.candidate)
		} else {
			None
		};
		// A sidebar update between captures must not retire the surface.
		// Send a reference-preserving repeat without extending its idle timer.
		let hold = !full
			&& !rects.is_empty()
			&& next.is_none()
			&& quality.codec == Codec::H264
			&& old.is_some_and(|r| rects.iter().all(|&cell| !inside(cell, r)))
			&& self.deadline().is_some_and(|deadline| now < deadline);
		let next = if hold { old } else { next };
		let warm = self.candidate == next || repair.is_some();
		self.candidate = next;
		if !hold {
			self.last = Some(now);
		}
		let bps = quality
			.bitrate
			.map_or(8_000_000, |n| n.get().saturating_mul(1000).min(100_000_000));
		if let Some(r) = next.filter(|_| !warm) {
			// Overlap cold session creation with the first candidate.
			// No pixels or reference frames are submitted speculatively.
			let (send, ready) = flume::bounded(1);
			if stencil_thread::blocking::run(stencil_thread::Qos::User, move || {
				if !send.is_disconnected() {
					let _ = send.try_send(Encoder::new(r, bps));
				}
			})
			.is_ok()
			{
				self.preparing = Some(ready);
			}
		} else if let Some(r) = next {
			if let Some(pending) = self.encode(frame, stride, r, seq, bps) {
				rects.retain(|cell| !inside(*cell, r));
				return Some(pending);
			}
			self.fail();
		} else {
			self.preparing = None;
		}
		self.encoder = None;
		if let Some(r) = old.or(deferred)
			&& !full
		{
			// sent[] contains original pixels, whereas the viewer has a
			// lossy reconstruction or hasn't received the candidate yet.
			rects.retain(|cell| !inside(*cell, r));
			for y in (r.y..r.y + r.height).step_by(TILE as usize) {
				for x in (r.x..r.x + r.width).step_by(TILE as usize) {
					rects.push(Rect { x, y, width: TILE, height: TILE });
				}
			}
		}
		None
	}

	fn encode(
		&mut self,
		frame: &[u8],
		stride: usize,
		r: Rect,
		seq: u64,
		bps: u32,
	) -> Option<Pending> {
		if let Some(ready) = self.preparing.take() {
			// Only the worker can encounter a cold start. The callback
			// for an actual frame never needs this worker to make progress.
			self.encoder = Some(ready.recv_timeout(Duration::from_secs(1)).ok()??);
		}
		if self
			.encoder
			.as_ref()
			.is_none_or(|e| e.rect != r || e.bps != bps)
		{
			self.encoder = Some(Encoder::new(r, bps)?);
		}
		let encoder = self.encoder.as_mut()?;
		let start = r.y as usize * stride + r.x as usize * 4;
		let src =
			frame.get(start..start + (r.height as usize - 1) * stride + r.width as usize * 4)?;
		let generation = encoder.generation;
		let (send, output) = flume::bounded(1);
		let done = RcBlock::new(move |sample: *mut c_void| {
			let mut data = Vec::with_capacity(MAX_VIDEO_PACKET);
			let mut key = 0;
			// SAFETY: VT lends the sample for this callback (null on failure).
			// The shim writes at most capacity bytes and returns their count.
			let len = unsafe { screen_packet(sample, data.as_mut_ptr(), MAX_VIDEO_PACKET, &mut key) };
			let tile =
				(len > 0 && len <= MAX_VIDEO_PACKET && (generation != 0 || key != 0)).then(|| {
					// SAFETY: screen_packet initialized exactly this prefix.
					unsafe { data.set_len(len) };
					data.shrink_to_fit();
					Tile {
						rect: r,
						data: TileData::H264 {
							generation: if key != 0 { seq } else { generation },
							key: key != 0,
							data,
						},
					}
				});
			let _ = send.try_send(tile);
		});
		// SAFETY: src covers every row. The shim copies pixels before
		// returning and VT copies the block for asynchronous completion.
		let submitted = unsafe {
			screen_encode(encoder.session.as_ptr(), src.as_ptr(), stride, r.width, r.height, &done)
		};
		submitted.then(|| Pending { output, deadline: Instant::now() + Duration::from_secs(1) })
	}
}

const fn inside(cell: Rect, r: Rect) -> bool {
	cell.x >= r.x && cell.x < r.x + r.width && cell.y >= r.y && cell.y < r.y + r.height
}

pub struct Decoder {
	import_failed: Arc<AtomicBool>,
	session:       NonNull<c_void>,
	rect:          Rect,
	generation:    u64,
	#[cfg(test)]
	pub readback:  Duration,
}
// SAFETY: The mirror serializes access and decoding is synchronous.
unsafe impl Send for Decoder {}

impl Drop for Decoder {
	fn drop(&mut self) {
		// SAFETY: Sole owner of this live decompression session.
		unsafe { screen_decoder_free(self.session.as_ptr()) }
	}
}

fn nal<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
	let (prefix, rest) = data.split_first_chunk::<4>()?;
	let (unit, tail) = rest.split_at_checked(u32::from_be_bytes(*prefix) as usize)?;
	*data = tail;
	(!unit.is_empty()).then_some(unit)
}

/// A decoded BGRA image. Keep this lease until the GPU finishes sampling
/// the surface so the decoder pool cannot reuse its pixels.
#[derive(Clone)]
pub struct VideoSurface {
	import_failed: Arc<AtomicBool>,
	rect:          Rect,
	image:         CFRetained<CVPixelBuffer>,
	surface:       CFRetained<IOSurfaceRef>,
}

// SAFETY: The completed pixel buffer is immutable. CoreVideo and IOSurface
// support cross-thread retention, read-only locking and release.
#[expect(clippy::non_send_fields_in_send_ty, reason = "immutable CoreVideo buffer, see above")]
unsafe impl Send for VideoSurface {}

impl VideoSurface {
	/// Position in the transmitted frame, before display scaling.
	pub const fn rect(&self) -> Rect {
		self.rect
	}

	/// Surface for Metal import. The caller must also hold this frame lease.
	pub fn surface(&self) -> CFRetained<IOSurfaceRef> {
		self.surface.clone()
	}

	/// On a failed import, read this frame once and use worker-side RGBA
	/// conversion for the rest of this decoder generation.
	pub fn fallback_rgba(&self) -> Option<Vec<u8>> {
		self.import_failed.store(true, Ordering::Relaxed);
		let pitch = self.rect.width as usize * 4;
		let mut pixels = vec![0; pitch * self.rect.height as usize];
		readback(&self.image, &mut pixels, pitch)?;
		Some(pixels)
	}

	pub(crate) fn read_into(&self, dst: &mut [u8], stride: usize) -> Option<()> {
		let start = self.rect.y as usize * stride + self.rect.x as usize * 4;
		readback(&self.image, &mut dst[start..], stride)
	}
}

pub enum Output {
	Pixels,
	Surface(VideoSurface),
}

pub fn decode(
	slot: &mut Option<Decoder>,
	tile: &Tile,
	seq: u64,
	surfaces: bool,
	dst: &mut Vec<u8>,
) -> Option<Output> {
	let TileData::H264 { generation, key, data } = &tile.data else {
		return None;
	};
	let r = tile.rect;
	debug_assert!(video_size(r) && data.len() <= MAX_VIDEO_PACKET);
	let mut sample = data.as_slice();
	if *key {
		*slot = None;
		let sps = nal(&mut sample)?;
		let pps = nal(&mut sample)?;
		if *generation != seq
			|| sps.len() > 65535
			|| pps.len() > 65535
			|| sps[0] & 31 != 7
			|| pps[0] & 31 != 8
		{
			return None;
		}
		// SAFETY: Parameter sets live through creation; the format copies them
		// and the shim validates coded dimensions before allocating a session.
		let session = NonNull::new(unsafe {
			screen_decoder_new(
				r.width,
				r.height,
				surfaces,
				sps.as_ptr(),
				sps.len(),
				pps.as_ptr(),
				pps.len(),
			)
		})?;
		*slot = Some(Decoder {
			import_failed: Arc::default(),
			session,
			rect: r,
			generation: *generation,
			#[cfg(test)]
			readback: Duration::ZERO,
		});
	}
	let decoder = slot.as_mut()?;
	if decoder.rect != r || decoder.generation != *generation {
		return None;
	}
	let mut rest = sample;
	let mut picture = false;
	while !rest.is_empty() {
		match nal(&mut rest)?[0] & 31 {
			1 if !key => picture = true,
			5 if *key => picture = true,
			6 | 9 | 12 => {},
			_ => return None,
		}
	}
	if !picture {
		return None;
	}
	// SAFETY: The synchronous decoder copies the sample and transfers a
	// retained pixel buffer on success.
	let image = unsafe {
		CFRetained::from_raw(NonNull::new(screen_decode(
			decoder.session.as_ptr(),
			sample.as_ptr(),
			sample.len(),
		))?)
	};
	let (w, h) = (r.width as usize, r.height as usize);
	if CVPixelBufferGetWidth(&image) != w
		|| CVPixelBufferGetHeight(&image) != h
		|| CVPixelBufferGetPixelFormatType(&image) != kCVPixelFormatType_32BGRA
	{
		return None;
	}
	if surfaces
		&& !decoder.import_failed.load(Ordering::Relaxed)
		&& let Some(surface) = CVPixelBufferGetIOSurface(Some(&image))
		&& surface.width() == w
		&& surface.height() == h
		&& surface.bytes_per_element() == 4
		&& surface.plane_count() == 0
		&& surface.pixel_format() == kCVPixelFormatType_32BGRA
	{
		return Some(Output::Surface(VideoSurface {
			rect: r,
			image,
			surface,
			import_failed: decoder.import_failed.clone(),
		}));
	}
	let offset = dst.len();
	dst.resize(offset + w * h * 4, 0);
	#[cfg(test)]
	let start = Instant::now();
	readback(&image, &mut dst[offset..], w * 4)?;
	#[cfg(test)]
	{
		decoder.readback = start.elapsed();
	}
	Some(Output::Pixels)
}

fn readback(image: &CVPixelBuffer, dst: &mut [u8], pitch: usize) -> Option<()> {
	let _span = tracing::trace_span!("video_readback").entered();
	let (w, h) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
	let flags = CVPixelBufferLockFlags::ReadOnly;
	// SAFETY: Retained image, paired with unlock below.
	if unsafe { CVPixelBufferLockBaseAddress(image, flags) } != 0 {
		return None;
	}
	let base = CVPixelBufferGetBaseAddress(image);
	let stride = CVPixelBufferGetBytesPerRow(image);
	let valid = !base.is_null() && stride >= w * 4;
	if valid {
		// SAFETY: The locked BGRA buffer provides h readable rows of stride
		// bytes.
		let rows = unsafe { std::slice::from_raw_parts(base.cast::<u8>(), stride * h) };
		for (src, out) in rows.chunks_exact(stride).zip(dst.chunks_mut(pitch)) {
			for (pixel, rgba) in src[..w * 4]
				.as_chunks::<4>()
				.0
				.iter()
				.zip(out[..w * 4].as_chunks_mut::<4>().0)
			{
				*rgba = [pixel[2], pixel[1], pixel[0], 255];
			}
		}
	}
	// SAFETY: Matching read lock above, no slices remain.
	unsafe { CVPixelBufferUnlockBaseAddress(image, flags) };
	valid.then_some(())
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn separate_motion_regions_keep_text_lossless_and_resist_jitter() {
		let stride = 14 * 64 * 4;
		let mut frame = vec![0; stride * 256];
		let mut cells = Vec::new();
		for y in (0..256).step_by(64) {
			for x in (0..896).step_by(64) {
				cells.push(Rect { x, y, width: 64, height: 64 });
			}
		}
		for (i, p) in frame.as_chunks_mut::<4>().0.iter_mut().enumerate() {
			let x = i % 896;
			p[1] = if (320..448).contains(&x) && x % 8 < 6 {
				0
			} else {
				x as u8
			};
		}
		let right = Rect { x: 448, y: 0, width: 448, height: 256 };
		assert_eq!(region(&cells, &frame, stride, None), Some(right));
		cells.retain(|r| r.x != 640);
		assert_eq!(region(&cells, &frame, stride, Some(right)), Some(right));
		assert_eq!(region(&cells, &frame, stride, None), Some(Rect { x: 0, width: 320, ..right }));
		assert_eq!(region(&cells[5..7], &frame, stride, None), None);
	}
}
