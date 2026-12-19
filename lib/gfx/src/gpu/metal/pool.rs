//! How macOS windows present: a pool of `IOSurface`s shown as a sublayer's
//! contents ([`Pool`]).
//!
//! A `CAMetalLayer` hands out at most three drawables, one on screen and two
//! queued. When the window server runs a refresh deeper than usual (commit to
//! glass in three refreshes, which happens display-wide under GPU load at
//! 165 Hz), a frame per refresh needs four, and the layer settles into showing
//! two refreshes out of three. The pool renders into its own [`COUNT`]
//! IOSurface-backed textures and shows each by setting it as the `contents` of
//! a sublayer of the window's `CAMetalLayer` (which itself never presents),
//! the way Chromium presents: the window server takes the newest contents at
//! each composite, and a surface is written again only once nothing shows or
//! reads it (`IOSurfaceIsInUse`).
//!
//! Frames publish from their command buffer's scheduled handler, so no thread
//! waits for Metal to schedule them ([`Lease::publish_when_scheduled`]);
//! frames presented inside the window's Core Animation transaction (live
//! resize, web view geometry) publish on the thread committing it. Publishing
//! is ordered by frame: an older frame whose handler runs late is dropped. The
//! sublayer's size always equals its contents', pinned top-left, and it never
//! animates, so a resize neither stretches nor slides a frame.
//!
//! The window server reports no presentation time for contents. Each refresh
//! that shows a new frame releases the surface of the frame before, so
//! [`Pool::observe`] estimates which refresh showed each frame from the
//! surfaces it finds released, for the window's [`DisplayMonitor`] and as
//! `drawable shown` trace events.

use std::{
	ptr::NonNull,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use block2::RcBlock;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFType, CGPoint};
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::{NSDictionary, NSNull, NSString};
use objc2_io_surface::{
	IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceColorSpace, kIOSurfaceHeight,
	kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_metal::{
	MTLCommandBuffer, MTLDevice, MTLPixelFormat, MTLStorageMode, MTLTextureDescriptor,
	MTLTextureUsage,
};
use objc2_quartz_core::{
	CAAction, CAAutoresizingMask, CACurrentMediaTime, CALayer, CAMetalLayer, CATransaction,
};
use parking_lot::Mutex;

use super::{Obj, device::Shared, resources::Texture};
use crate::{
	gpu::types::{Error, Format, SurfaceConfig},
	presentation::DisplayMonitor,
};

/// Surfaces per window: one on screen, one the window server may still be
/// compositing from, and frames being drawn or waiting to show.
const COUNT: usize = 5;

/// One `IOSurface` and the Metal texture rendering into it.
struct Slot {
	surface: CFRetained<IOSurfaceRef>,
	texture: Texture,
	/// In device pixels.
	size:    [u32; 2],
	/// Leased to a frame that has not published it yet.
	leased:  AtomicBool,
}

// SAFETY: IOSurfaces are reference-counted system objects whose retain,
// release and `IOSurfaceIsInUse` work from any thread; the Metal texture is
// thread-safe, and only the frame holding the lease writes the pixels.
#[expect(clippy::non_send_fields_in_send_ty, reason = "see the safety comment")]
unsafe impl Send for Slot {}
// SAFETY: as above; shared access reads immutable handles or the atomic.
unsafe impl Sync for Slot {}

/// A published surface, watched until the window server releases it.
struct Watch {
	surface: CFRetained<IOSurfaceRef>,
	/// Its frame's place among published frames (from 1).
	frame:   u64,
	/// The window server took it: `IOSurfaceIsInUse` was seen true.
	taken:   bool,
}

// SAFETY: see `Slot`.
#[expect(clippy::non_send_fields_in_send_ty, reason = "see the safety comment")]
unsafe impl Send for Watch {}

#[derive(Default)]
struct State {
	/// The surfaces of the current size.
	slots:   Vec<Arc<Slot>>,
	/// The surface last published: never written while it shows.
	front:   Option<Arc<Slot>>,
	size:    [u32; 2],
	/// Frames leased so far: the order they publish in.
	leased:  u64,
	/// Published surfaces not yet released, while frames are measured or
	/// traced ([`Pool::observe`]).
	watched: Vec<Watch>,
	/// The last published frame [`Pool::observe`] accounted for.
	settled: u64,
}

impl State {
	/// A surface no frame holds, not on screen and not read by the window
	/// server.
	fn free(&self) -> Option<&Arc<Slot>> {
		self.slots.iter().find(|slot| {
			!slot.leased.load(Ordering::Acquire)
				&& self
					.front
					.as_ref()
					.is_none_or(|front| !Arc::ptr_eq(front, slot))
				&& !slot.surface.is_in_use()
		})
	}
}

/// The sublayer of a window's `CAMetalLayer` showing frames, and the
/// surfaces they render into.
pub(super) struct Pool {
	child:     Obj<CALayer>,
	state:     Mutex<State>,
	/// Held across the transaction showing a frame, so frames show in order.
	published: Mutex<Published>,
	monitor:   DisplayMonitor,
}

#[derive(Default)]
struct Published {
	/// [`State::leased`] of the frame shown last.
	order:     u64,
	/// Frames published so far.
	count:     u64,
	/// Scale of the configured buffers, never sampled from AppKit on a
	/// Metal scheduling thread.
	scale:     f64,
	/// Last applied device-pixel size on `child`.
	last_size: [u32; 2],
}

impl Published {
	fn retire(&mut self, state: &mut State) {
		// Reject every lease from the old backing, including one whose
		// scheduled handler has not yet run. Keep the front until replaced.
		self.order = state.leased;
		self.last_size = [0, 0];
		state.slots.clear();
	}
}

impl Pool {
	/// Adds the showing sublayer to `parent`, filling it.
	pub(super) fn new(parent: &CAMetalLayer) -> Arc<Self> {
		let child = CALayer::layer();
		// No implicit animation: a frame's size, place and pixels change
		// together, at once.
		let none = NSNull::null();
		let keys =
			["bounds", "position", "contents", "contentsScale", "hidden"].map(NSString::from_str);
		let actions: Vec<&ProtocolObject<dyn CAAction>> = keys
			.iter()
			.map(|_| ProtocolObject::from_ref(&*none))
			.collect();
		let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
		child.setActions(Some(&NSDictionary::from_slices(&keys, &actions)));
		// Pinned to the parent's top-left corner as it resizes: top is y = 0
		// in a flipped parent, its height otherwise.
		let flipped = parent.isGeometryFlipped();
		child.setAnchorPoint(CGPoint::new(0.0, if flipped { 0.0 } else { 1.0 }));
		child.setAutoresizingMask(
			CAAutoresizingMask::LayerMaxXMargin
				| if flipped {
					CAAutoresizingMask::LayerMaxYMargin
				} else {
					CAAutoresizingMask::LayerMinYMargin
				},
		);
		CATransaction::begin();
		CATransaction::setDisableActions(true);
		child.setFrame(parent.bounds());
		child.setContentsScale(parent.contentsScale());
		parent.addSublayer(&child);
		CATransaction::commit();
		Arc::new(Self {
			child:     Obj(child),
			state:     Mutex::default(),
			published: Mutex::default(),
			monitor:   DisplayMonitor::new(true),
		})
	}

	/// A different display or profile can have the same size and scale.
	pub(super) fn reset_backing(&self) {
		let mut published = self.published.lock();
		let mut state = self.state.lock();
		tracing::info!(size = ?state.size, scale = published.scale, slots = state.slots.len(),
			"retiring IOSurface pool for display change");
		published.retire(&mut state);
	}

	/// Keep the old contents at their old scale until the replacement pixels,
	/// bounds and scale can be installed together in one CA transaction.
	pub(super) fn configure(&self, config: &SurfaceConfig, parent: &CAMetalLayer) {
		let scale = parent.contentsScale();
		let mut published = self.published.lock();
		self.child.setOpaque(config.opaque);
		let mut state = self.state.lock();
		if state.size != config.size || published.scale != scale {
			tracing::debug!(old_size = ?state.size, size = ?config.size,
				old_scale = published.scale, scale, "reconfiguring IOSurface pool");
			published.retire(&mut state);
			state.size = config.size;
			published.scale = scale;
		}
	}

	/// Whether a frame could lease a surface now.
	pub(super) fn available(&self) -> bool {
		let state = self.state.lock();
		state.slots.len() < COUNT || state.free().is_some()
	}

	/// The window's presentation measurements.
	pub(super) fn monitor(&self) -> DisplayMonitor {
		self.monitor.clone()
	}

	/// Leases a free surface, making one while fewer than [`COUNT`] exist;
	/// `None` while every surface is out.
	///
	/// # Errors
	/// [`Error::OutOfMemory`] or [`Error::CreateSurface`]: the surface or
	/// its texture could not be made.
	pub(super) fn lease(self: &Arc<Self>, shared: &Shared) -> Result<Option<Lease>, Error> {
		let mut state = self.state.lock();
		let slot = match state.free() {
			Some(slot) => Arc::clone(slot),
			None if state.slots.len() < COUNT => {
				let slot = Arc::new(make(shared, state.size)?);
				state.slots.push(Arc::clone(&slot));
				tracing::debug!(size = ?state.size, slots = state.slots.len(),
					"allocated sRGB IOSurface");
				slot
			},
			None => return Ok(None),
		};
		slot.leased.store(true, Ordering::Release);
		state.leased += 1;
		Ok(Some(Lease {
			slot,
			pool: Arc::clone(self),
			order: state.leased,
			at: CACurrentMediaTime(),
		}))
	}

	/// Shows `lease`'s frame unless a later frame showed already. `nested`:
	/// inside the window's open transaction, which commits it.
	fn publish(&self, lease: &Lease, nested: bool) {
		let mut published = self.published.lock();
		if lease.order <= published.order {
			return;
		}
		published.order = lease.order;
		published.count += 1;
		let frame = published.count;
		let slot = &lease.slot;
		let [width, height] = slot.size;
		CATransaction::begin();
		CATransaction::setDisableActions(true);
		if published.last_size != slot.size {
			let scale = published.scale;
			self.child.setContentsScale(scale);
			let mut bounds = self.child.bounds();
			bounds.size.width = f64::from(width) / scale;
			bounds.size.height = f64::from(height) / scale;
			self.child.setBounds(bounds);
			published.last_size = slot.size;
		}
		// SAFETY: an IOSurface is toll-free bridged to the `contents` object
		// Core Animation takes, and the slot keeps it alive past the commit.
		unsafe {
			self
				.child
				.setContents(Some(NonNull::from(&*slot.surface).cast::<AnyObject>().as_ref()));
		}
		CATransaction::commit();
		if !nested {
			CATransaction::flush();
		}
		tracing::trace!(
			target: "stencil_platform::drawables",
			layer = self.monitor.id(),
			frame,
			nested,
			since_lease_ms = (CACurrentMediaTime() - lease.at) * 1000.0,
			"drawable published"
		);
		// Keep the front pointer in the same publication order as contents:
		// a delayed older callback must not make the visible slot leasable.
		let watch = tracing::enabled!(tracing::Level::TRACE) || self.monitor.collecting();
		if watch {
			self.monitor.acquired(frame_id(frame), lease.at);
		}
		let mut state = self.state.lock();
		state.front = Some(Arc::clone(slot));
		if watch {
			state
				.watched
				.push(Watch { surface: slot.surface.clone(), frame, taken: false });
		}
	}

	/// Accounts for the frames the window server showed since the last call,
	/// with the refresh that began at `vsync` (`CACurrentMediaTime` seconds):
	/// a surface it released was replaced on screen by the frame published
	/// after it. The window calls it once per refresh.
	pub(super) fn observe(&self, vsync: f64) {
		let published = self.published.lock().count;
		let mut state = self.state.lock();
		if state.watched.is_empty() {
			state.settled = published;
			return;
		}
		let mut shown = None;
		state.watched.retain_mut(|watch| {
			if watch.surface.is_in_use() {
				watch.taken = true;
				return true;
			}
			if watch.taken {
				shown = shown.max(Some(watch.frame + 1));
				return false;
			}
			// Not taken yet, or replaced before the window server took it.
			watch.frame + COUNT as u64 > published
		});
		let Some(shown) = shown.filter(|&frame| frame > state.settled && frame <= published) else {
			return;
		};
		// Frames published between the last shown and this one never reached
		// the screen.
		for frame in state.settled + 1..shown {
			self.monitor.shown(frame_id(frame), 0.0);
			tracing::trace!(
				target: "stencil_platform::drawables",
				layer = self.monitor.id(),
				frame,
				"drawable dropped"
			);
		}
		state.settled = shown;
		drop(state);
		let counters = self.monitor.shown(frame_id(shown), vsync);
		tracing::trace!(
			target: "stencil_platform::drawables",
			layer = self.monitor.id(),
			frame = shown,
			queued = published - shown,
			dropped = false,
			estimated = true,
			ago_ms = (CACurrentMediaTime() - vsync) * 1000.0,
			counter.frame.shown_interval_ms = counters.and_then(|(interval, _)| interval),
			counter.frame.glass_latency = counters.map(|(_, latency)| f64::from(latency)),
			"drawable shown"
		);
	}

	/// Takes the sublayer out of its parent (the surface is going away).
	pub(super) fn remove(&self) {
		self.child.removeFromSuperlayer();
	}
}

/// The [`DisplayMonitor`] id of the `frame`-th published frame.
fn frame_id(frame: u64) -> usize {
	usize::try_from(frame).unwrap_or(usize::MAX)
}

/// A surface leased to one frame until it publishes or drops it.
pub(super) struct Lease {
	slot:  Arc<Slot>,
	pool:  Arc<Pool>,
	order: u64,
	/// When the frame took it (`CACurrentMediaTime` seconds).
	at:    f64,
}

impl Lease {
	pub(super) fn texture(&self) -> Texture {
		self.slot.texture.clone()
	}

	/// Shows the frame inside the window's open Core Animation transaction,
	/// on the thread committing it, once its command buffer is scheduled.
	pub(super) fn publish_nested(self) {
		self.pool.publish(&self, true);
	}

	/// Shows the frame from `buffer`'s scheduled handler: Metal has taken
	/// its work, which the window server waits for before reading the
	/// surface.
	pub(super) fn publish_when_scheduled(self, buffer: &ProtocolObject<dyn MTLCommandBuffer>) {
		let lease = Mutex::new(Some(self));
		let handler = RcBlock::new(move |_: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
			let lease = lease.lock().take();
			if let Some(lease) = lease {
				lease.pool.publish(&lease, false);
			}
		});
		// SAFETY: the buffer is not committed yet; Metal copies the block
		// (retaining it) and calls it once, with the buffer, on its own
		// thread; the block owns everything it reads.
		unsafe { buffer.addScheduledHandler(RcBlock::as_ptr(&handler)) };
	}
}

impl Drop for Lease {
	fn drop(&mut self) {
		self.slot.leased.store(false, Ordering::Release);
	}
}

/// A BGRA8 `IOSurface` of `width` × `height`, tagged sRGB like the layer, and
/// a texture rendering into it.
fn make(shared: &Shared, [width, height]: [u32; 2]) -> Result<Slot, Error> {
	let (w, h) = (CFNumber::new_i64(width.into()), CFNumber::new_i64(height.into()));
	let bytes = CFNumber::new_i32(4);
	let bgra = CFNumber::new_i32(i32::from_be_bytes(*b"BGRA"));
	// SAFETY: immutable IOSurface framework constants.
	let keys = unsafe {
		[kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat]
	};
	let values: [&CFType; 4] = [&w, &h, &bytes, &bgra];
	let properties = CFDictionary::from_slices(&keys, &values);
	// SAFETY: the four properties of a single-plane BGRA8 surface, each the
	// CFNumber its key takes.
	let surface = unsafe { IOSurfaceRef::new(properties.as_opaque()) }
		.ok_or_else(|| Error::OutOfMemory(format!("{width}×{height} IOSurface")))?;
	// SAFETY: immutable CoreGraphics color-space name constant.
	let profile = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
		.and_then(|space| space.property_list())
		.ok_or_else(|| Error::CreateSurface("cannot serialize sRGB for IOSurface".into()))?;
	// SAFETY: kIOSurfaceColorSpace takes CGColorSpaceCopyPropertyList output.
	unsafe { surface.set_value(kIOSurfaceColorSpace, &profile) };
	let descriptor = MTLTextureDescriptor::new();
	descriptor.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
	// SAFETY: the surface's own, non-zero size.
	unsafe {
		descriptor.setWidth(width as usize);
		descriptor.setHeight(height as usize);
	}
	descriptor.setUsage(MTLTextureUsage::RenderTarget);
	descriptor.setStorageMode(if shared.unified {
		MTLStorageMode::Shared
	} else {
		MTLStorageMode::Managed
	});
	let texture = shared
		.raw
		.newTextureWithDescriptor_iosurface_plane(&descriptor, &surface, 0)
		.ok_or_else(|| Error::CreateSurface(format!("{width}×{height} IOSurface texture")))?;
	Ok(Slot {
		surface,
		texture: Texture::from_raw(Obj(texture), Format::Bgra8),
		size: [width, height],
		leased: AtomicBool::new(false),
	})
}

#[cfg(test)]
mod tests {
	use objc2_metal::MTLCreateSystemDefaultDevice;

	use super::*;
	use crate::gpu::{
		faults::Faults,
		metal::Device,
		types::{Format, Pacing},
	};

	fn config(size: [u32; 2]) -> SurfaceConfig {
		SurfaceConfig { format: Format::Bgra8, size, pacing: Pacing::Fifo, opaque: true, latency: 2 }
	}

	fn pool() -> (Arc<Pool>, Arc<Shared>) {
		let raw = MTLCreateSystemDefaultDevice().expect("a Metal device");
		let device = Device::open(&raw, Arc::new(Faults::default())).unwrap();
		let parent = CAMetalLayer::new();
		let pool = Pool::new(&parent);
		pool.configure(&config([64, 48]), &parent);
		(pool, Arc::clone(device.shared()))
	}

	#[test]
	fn backing_move_publishes_scale_bounds_and_pixels_together() {
		let (pool, shared) = pool();
		let parent = CAMetalLayer::new();
		parent.addSublayer(&pool.child);
		parent.setContentsScale(2.0);
		pool.configure(&config([128, 96]), &parent);
		pool.lease(&shared).unwrap().unwrap().publish_nested();
		let late = pool.lease(&shared).unwrap().unwrap();
		let original = pool.state.lock().front.clone().unwrap();
		parent.setContentsScale(1.0);
		pool.configure(&config([64, 48]), &parent);
		late.publish_nested();
		assert_eq!(pool.child.contentsScale(), 2.0);
		assert!(Arc::ptr_eq(&original, pool.state.lock().front.as_ref().unwrap()));
		let next = pool.lease(&shared).unwrap().unwrap();
		// A second move before Metal's scheduled handler must not resize
		// pixels already drawn for the 1x display.
		parent.setContentsScale(2.0);
		next.publish_nested();
		assert_eq!(pool.child.contentsScale(), 1.0);
		let bounds = pool.child.bounds();
		assert_eq!((bounds.size.width, bounds.size.height), (64.0, 48.0));
	}

	#[test]
	fn equal_size_display_change_retires_old_buffers_and_keeps_srgb() {
		let (pool, shared) = pool();
		let old = pool.lease(&shared).unwrap().unwrap();
		let slot = Arc::clone(&old.slot);
		drop(old);
		pool.reset_backing();
		let next = pool.lease(&shared).unwrap().unwrap();
		assert!(!Arc::ptr_eq(&slot, &next.slot));
		// SAFETY: immutable framework keys and a serialized color space.
		unsafe {
			let profile = next.slot.surface.value(kIOSurfaceColorSpace).unwrap();
			let actual = CGColorSpace::with_property_list(&profile).unwrap();
			let srgb = CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).unwrap();
			assert_eq!(actual, srgb);
		}
	}

	#[test]
	fn a_frame_scheduled_late_never_replaces_a_newer_one() {
		let (pool, shared) = pool();
		let older = pool.lease(&shared).unwrap().unwrap();
		let newer = pool.lease(&shared).unwrap().unwrap();
		let newer_surface = NonNull::from(&*newer.slot.surface);
		newer.publish_nested();
		older.publish_nested();
		let state = pool.state.lock();
		let front = state.front.as_ref().expect("a frame showed");
		assert_eq!(NonNull::from(&*front.surface), newer_surface);
		assert_eq!(pool.published.lock().count, 1);
	}

	#[test]
	fn the_surface_on_screen_and_those_out_are_never_leased_again() {
		let (pool, shared) = pool();
		let mut leases: Vec<Lease> = (0..COUNT)
			.map(|_| pool.lease(&shared).unwrap().unwrap())
			.collect();
		assert!(!pool.available());
		assert!(pool.lease(&shared).unwrap().is_none());
		leases.remove(0).publish_nested();
		// The published one is on screen; the others are still drawing.
		assert!(pool.lease(&shared).unwrap().is_none());
		drop(leases.remove(0));
		let again = pool.lease(&shared).unwrap().expect("a returned surface");
		let front = pool.state.lock().front.clone().unwrap();
		assert!(!Arc::ptr_eq(&again.slot, &front));
	}
}
