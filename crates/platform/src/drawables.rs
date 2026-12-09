//! The Apple hosts' `CAMetalLayer` ([`MetalLayer`]): it counts the drawables
//! Core Animation still holds, so a frame can wait for one without blocking
//! in `nextDrawable`.
//!
//! With display sync on (vsync), a presented drawable stays queued until
//! Core Animation shows it, and the one on screen stays until the next one
//! replaces it. Once all `maximumDrawableCount` drawables are held,
//! `nextDrawable` blocks the calling thread (the main thread) until one comes
//! back, for up to a second (the layer's timeout). Whenever the display takes
//! frames slower than the display link asks for them, input then queues behind
//! those waits with no CPU in use.
//! [`MetalLayer::can_present`] says whether a drawable is free.
//!
//! A display-link callback often finds every drawable held: the one the
//! display shows next comes back (its presented handler runs) only as it
//! shows, anywhere from a fraction of a millisecond after the callback to
//! nearly a refresh later (about 5.9 ms into a 6.06 ms refresh on a 165 Hz
//! external display). The window updates the document either way, but only
//! paints once a drawable is free. [`MetalLayer::when_presentable`] delivers
//! the actual return: if it precedes the update's target, there is still
//! time to paint that update; otherwise the next tick draws fresh content.

use std::{
	collections::{BTreeMap, VecDeque},
	ptr::NonNull,
	sync::{Arc, OnceLock},
	time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{
	DefinedClass, define_class, msg_send,
	rc::{Allocated, Retained},
	runtime::{AnyObject, NSObjectProtocol},
	sel,
};
use objc2_foundation::NSObject;
use objc2_quartz_core::{CACurrentMediaTime, CALayer, CAMetalLayer};
use parking_lot::Mutex;

/// How long the count may stand still at the limit before it is no longer
/// trusted (a presented handler that never ran), so a drawable is asked for
/// anyway; the surface keeps the layer's own one-second timeout for that
/// case.
const STALL: Duration = Duration::from_secs(1);

/// Tracks drawables handed out and not yet shown.
#[derive(Debug)]
pub struct Drawables {
	held:      Arc<Mutex<Held>>,
	// Metal retains the same block for each registration; it captures only the
	// count.
	presented: OnceLock<RcBlock<dyn Fn(NonNull<AnyObject>)>>,
}

/// [`Drawables`]' count.
struct Held {
	/// Drawables handed out whose presented handler has not run.
	queued:   usize,
	/// When the count last changed.
	progress: Instant,
	/// Runs once `queued` drops below the limit it came with
	/// ([`MetalLayer::when_presentable`]).
	waiter:   Option<(usize, Waiter)>,
	/// Optional presentation measurements, protected by the same count lock.
	measure:  Measurements,
}

/// A callback waiting for a free drawable, run on a Metal thread.
type Waiter = Box<dyn FnOnce() + Send>;

impl std::fmt::Debug for Held {
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		f.debug_struct("Held")
			.field("queued", &self.queued)
			.field("progress", &self.progress)
			.field("waiting", &self.waiter.is_some())
			.finish()
	}
}

impl Default for Drawables {
	fn default() -> Self {
		Self {
			held:      Arc::new(Mutex::new(Held {
				queued:   0,
				progress: Instant::now(),
				waiter:   None,
				measure:  Measurements::default(),
			})),
			presented: OnceLock::new(),
		}
	}
}

impl Drawables {
	/// Counts `drawable` until its presented handler runs (Core Animation
	/// showed it); a handler that never runs is covered by [`STALL`].
	/// Drawables without presented handlers (the iOS Simulator's) are not
	/// counted: there `nextDrawable` may block as it would without a count.
	fn track(&self, drawable: &AnyObject) {
		// SAFETY: every drawable is an NSObject, whose `respondsToSelector:`
		// takes a selector and returns a BOOL.
		let presents: bool =
			unsafe { msg_send![drawable, respondsToSelector: sel!(addPresentedHandler:)] };
		if !presents {
			return;
		}
		{
			let mut held = self.held.lock();
			held.queued += 1;
			if !held.measure.captures.is_empty() {
				held
					.measure
					.acquire(NonNull::from(drawable).addr().get(), CACurrentMediaTime());
			}
			held.progress = Instant::now();
		}
		let handler = self.presented.get_or_init(|| {
			let count = Arc::clone(&self.held);
			let layer = Arc::as_ptr(&self.held).addr();
			RcBlock::new(move |drawable: NonNull<AnyObject>| {
				let trace = tracing::enabled!(tracing::Level::TRACE);
				let (waiter, queued, at, counter) = {
					let mut held = count.lock();
					held.queued = held.queued.saturating_sub(1);
					held.progress = Instant::now();
					let queued = held.queued;
					let waiter = held
						.waiter
						.take_if(|(limit, _)| queued + 1 < *limit)
						.map(|(_, waiter)| waiter);
					let at =
						(trace || !held.measure.pending.is_empty()).then(|| presented_time(drawable));
					let counter = at.and_then(|at| held.measure.finish(drawable.addr().get(), at));
					(waiter, queued, at, counter)
				};
				if trace && let Some(at) = at {
					shown(at, layer, queued, counter);
				}
				if let Some(waiter) = waiter {
					waiter();
				}
			})
		});
		// SAFETY: `drawable` is the `id<MTLDrawable>` `nextDrawable` returned;
		// `addPresentedHandler:` takes an `MTLDrawablePresentedHandler`
		// (`void (^)(id<MTLDrawable>)`), which the block matches. Metal copies
		// it and can call it from any thread: the only capture is mutex state.
		let () = unsafe { msg_send![drawable, addPresentedHandler: &**handler] };
	}
}

/// Traces when Core Animation showed `drawable` (its `presentedTime`):
/// `ago_ms` before this event, or `dropped` when it never showed. Frame
/// callbacks only see when frames were presented; this is what the display
/// did with them. `layer` tells a window's layers apart, `queued` counts
/// the drawables still presented and not shown.
fn shown(at: f64, layer: usize, queued: usize, counters: Option<(Option<f64>, u32)>) {
	let dropped = at == 0.0;
	let ago_ms = if dropped {
		0.0
	} else {
		(CACurrentMediaTime() - at) * 1000.0
	};
	tracing::trace!(
		layer,
		queued,
		dropped,
		ago_ms,
		counter.frame.shown_interval_ms = counters.and_then(|(interval, _)| interval),
		counter.frame.glass_latency = counters.map(|(_, l)| f64::from(l)),
		"drawable shown"
	);
}

/// The scanout timestamp, or zero when Core Animation discarded the drawable.
fn presented_time(drawable: NonNull<AnyObject>) -> f64 {
	// SAFETY: Metal supplies the live MTLDrawable registered with this handler;
	// presentedTime takes no arguments and returns a CFTimeInterval.
	unsafe { msg_send![drawable.as_ref(), presentedTime] }
}

/// A window's presentation stream. Readers are independent: resetting a perf
/// collection does not reset a profile or `perf mark` on the same display.
#[derive(Debug, Clone)]
pub struct DisplayMonitor(Arc<Mutex<Held>>);

#[derive(Default)]
struct Measurements {
	hz:         f64,
	/// Monotonic capture ID; acquisitions belong only to captures already open.
	generation: u64,
	/// Normally FIFO. A dropped drawable can complete out of order: identify
	/// it by its address (Metal retains it until its handler runs).
	pending:    VecDeque<(usize, f64, f64, u64)>,
	captures:   Vec<Capture>,
}

struct Capture {
	id:       u64,
	stats:    DisplayStats,
	previous: Option<(f64, f64, u32)>,
	profile:  bool,
}

/// What the display did with the drawables acquired during a collection.
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayStats {
	/// Drawables actually shown, including the first after each idle break.
	pub frames_shown:    u64,
	/// Drawables explicitly discarded by the display (zero `presentedTime`).
	pub display_dropped: u64,
	/// Refreshes between successive shown frames in continuous runs (less
	/// than 30 ms apart, or 4½ refreshes on a slower display).
	pub refreshes:       u64,
	/// Continuous shown intervals spanning one, two, or at least three
	/// refreshes.
	pub shown_intervals: [u64; 3],
	/// Acquisition-to-glass latency in vsync boundaries.
	pub glass_latency:   BTreeMap<u32, u64>,
	/// Changes in latency between successive shown frames.
	pub latency_changes: u64,
}

impl Measurements {
	fn acquire(&mut self, drawable: usize, at: f64) {
		self
			.pending
			.push_back((drawable, at, self.hz, self.generation));
	}

	fn finish(&mut self, drawable: usize, shown: f64) -> Option<(Option<f64>, u32)> {
		let i = self.pending.iter().position(|p| p.0 == drawable)?;
		let (_, acquired, hz, generation) = self.pending.remove(i)?;
		let mut counters = None;
		for capture in self.captures.iter_mut().filter(|c| c.id <= generation) {
			if shown == 0.0 {
				capture.stats.display_dropped += 1;
				continue;
			}
			let s = &mut capture.stats;
			// Tolerate a 5%-of-period timestamp offset at the scan boundary,
			// as in the trace-based commit-to-glass analysis.
			let latency = ((shown - acquired) * hz - 0.05).ceil() as u32;
			*s.glass_latency.entry(latency).or_default() += 1;
			s.frames_shown += 1;
			let interval =
				capture
					.previous
					.replace((shown, hz, latency))
					.and_then(|(at, old_hz, l)| {
						s.latency_changes += u64::from(l != latency);
						let gap = shown - at;
						if hz != old_hz || !(0.0..0.030_f64.max(4.5 / hz)).contains(&gap) {
							return None;
						}
						let n = (gap * hz).round() as u32;
						if n == 0 {
							return None;
						}
						s.refreshes += u64::from(n);
						s.shown_intervals[(n.min(3) - 1) as usize] += 1;
						Some(gap * 1000.0)
					});
			if capture.profile {
				counters = Some((interval, latency));
			}
		}
		counters
	}
}

impl DisplayMonitor {
	/// A monitor for a layer whose drawables report presentation.
	pub(crate) fn for_layer(layer: &CAMetalLayer) -> Option<Self> {
		layer
			.downcast_ref::<MetalLayer>()
			.map(|l| Self(Arc::clone(&l.ivars().held)))
	}

	/// Stable per-window identifier, also the `drawable shown` trace's `layer`.
	pub fn id(&self) -> usize {
		Arc::as_ptr(&self.0).addr()
	}

	/// Updates the refresh used for subsequent acquisitions after a display
	/// change.
	pub fn set_refresh_hz(&self, hz: f64) {
		self.0.lock().measure.hz = hz;
	}

	/// Starts an independent window of measurements. A profile may record
	/// the continuous shown interval (ms) and glass latency (refreshes) live.
	pub fn capture(&self, profile: bool) -> DisplayCapture {
		let mut held = self.0.lock();
		let m = &mut held.measure;
		m.generation += 1;
		let id = m.generation;
		m.captures
			.push(Capture { id, stats: DisplayStats::default(), previous: None, profile });
		DisplayCapture { monitor: self.clone(), id }
	}
}

/// One measurement interval; dropping it stops its collection.
#[derive(Debug)]
pub struct DisplayCapture {
	monitor: DisplayMonitor,
	id:      u64,
}

impl DisplayCapture {
	/// The layer from which this capture collects presentation timestamps.
	pub fn layer(&self) -> usize {
		self.monitor.id()
	}

	/// The completed drawables' statistics as of this call.
	pub fn stats(&self) -> DisplayStats {
		self
			.monitor
			.0
			.lock()
			.measure
			.captures
			.iter()
			.find(|c| c.id == self.id)
			.expect("a live capture is registered")
			.stats
			.clone()
	}
}

impl Drop for DisplayCapture {
	fn drop(&mut self) {
		self
			.monitor
			.0
			.lock()
			.measure
			.captures
			.retain(|c| c.id != self.id);
	}
}

define_class!(
	// SAFETY:
	// - CAMetalLayer may be subclassed and has no subclassing requirements.
	// - `MetalLayer` does not implement `Drop`.
	#[unsafe(super(CAMetalLayer, CALayer, NSObject))]
	#[ivars = Drawables]
	pub struct MetalLayer;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for MetalLayer {}

	// SAFETY: each method matches the Core Animation declaration of its
	// selector and calls the superclass's implementation.
	impl MetalLayer {
		// UIKit makes a view's layer from `layerClass` with `init`.
		#[unsafe(method_id(init))]
		fn init(this: Allocated<Self>) -> Option<Retained<Self>> {
			let this = this.set_ivars(Drawables::default());
			// SAFETY: CALayer's designated initializer.
			unsafe { msg_send![super(this), init] }
		}

		// Core Animation copies layers (presentation layers) with
		// `initWithLayer:`; a copy hands out no drawables of its own.
		#[unsafe(method_id(initWithLayer:))]
		fn init_with_layer(this: Allocated<Self>, layer: &AnyObject) -> Option<Retained<Self>> {
			let this = this.set_ivars(Drawables::default());
			// SAFETY: CALayer's copying initializer with the layer it was given.
			unsafe { msg_send![super(this), initWithLayer: layer] }
		}

		#[unsafe(method_id(nextDrawable))]
		fn next_drawable(&self) -> Option<Retained<AnyObject>> {
			// SAFETY: CAMetalLayer's `nextDrawable` takes nothing and returns
			// an autoreleased `id<CAMetalDrawable>` or nil.
			let drawable: Option<Retained<AnyObject>> =
				unsafe { msg_send![super(self), nextDrawable] };
			if let Some(drawable) = &drawable {
				self.ivars().track(drawable);
			}
			drawable
		}
	}
);

impl MetalLayer {
	/// A new layer with nothing handed out (iOS makes the view's layer from
	/// `layerClass` instead).
	#[cfg(target_os = "macos")]
	pub fn new() -> Retained<Self> {
		use objc2::ClassType as _;
		// SAFETY: `new` is `alloc` + `init`, which `MetalLayer` overrides to
		// set its ivars.
		unsafe { msg_send![Self::class(), new] }
	}

	/// Whether `nextDrawable` would return without waiting: fewer drawables
	/// held than the layer allows, counting the one on screen. A count stuck
	/// at the limit for [`STALL`] is not trusted.
	pub fn can_present(&self) -> bool {
		let held = self.ivars().held.lock();
		held.queued + 1 < self.maximumDrawableCount() || held.progress.elapsed() >= STALL
	}

	/// Runs `waiter` once [`Self::can_present`] would say yes: at once when
	/// it does now, else from the presented handler that frees a drawable
	/// (on a Metal thread). A later call replaces a waiter still waiting.
	pub fn when_presentable(&self, waiter: impl FnOnce() + Send + 'static) {
		let limit = self.maximumDrawableCount();
		{
			let mut held = self.ivars().held.lock();
			if held.queued + 1 >= limit {
				held.waiter = Some((limit, Box::new(waiter)));
				return;
			}
		}
		waiter();
	}
}

/// [`MetalLayer::can_present`] of `layer`, true for a layer of another class.
pub fn can_present(layer: &CAMetalLayer) -> bool {
	layer
		.downcast_ref::<MetalLayer>()
		.is_none_or(MetalLayer::can_present)
}

/// [`MetalLayer::when_presentable`] of `layer`; a layer of another class
/// counts nothing, so `waiter` never runs (its frame waits for the next
/// refresh).
pub fn when_presentable(layer: &CAMetalLayer, waiter: impl FnOnce() + Send + 'static) {
	if let Some(layer) = layer.downcast_ref::<MetalLayer>() {
		layer.when_presentable(waiter);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn two_of_three_at_three_refreshes_to_glass() {
		let monitor = DisplayMonitor(Drawables::default().held);
		monitor.set_refresh_hz(165.0);
		let capture = monitor.capture(false);
		let mut held = monitor.0.lock();
		let m = &mut held.measure;
		for tick in (0..=300).filter(|tick| tick % 3 != 2) {
			let v = f64::from(tick) / 165.0;
			m.acquire(1, v + 0.001);
			m.finish(1, v + 3.0 / 165.0);
		}
		drop(held);
		let stats = capture.stats();
		assert_eq!(stats.frames_shown, 201);
		assert_eq!(stats.refreshes, 300);
		assert_eq!(stats.shown_intervals, [100, 100, 0]);
		assert_eq!(stats.glass_latency, BTreeMap::from([(3, 201)]));
		assert_eq!(stats.latency_changes, 0);
	}

	#[test]
	fn in_flight_drawables_and_drops_do_not_shift_the_pairs() {
		let monitor = DisplayMonitor(Drawables::default().held);
		monitor.set_refresh_hz(100.0);
		let old = monitor.capture(false);
		monitor.0.lock().measure.acquire(1, 0.001);
		let fresh = monitor.capture(false);
		let mut held = monitor.0.lock();
		let m = &mut held.measure;
		m.acquire(2, 0.011);
		m.finish(1, 0.020); // Before the new collection.
		m.acquire(3, 0.021);
		m.finish(3, 0.0); // Returned before the older one.
		m.finish(2, 0.040);
		m.acquire(4, 0.041);
		m.finish(4, 0.060);
		drop(held);
		assert_eq!(old.stats().frames_shown, 3);
		let stats = fresh.stats();
		assert_eq!(stats.display_dropped, 1);
		assert_eq!(stats.frames_shown, 2);
		assert_eq!(stats.glass_latency, BTreeMap::from([(2, 1), (3, 1)]));
		assert_eq!(stats.latency_changes, 1);
		assert_eq!(stats.shown_intervals, [0, 1, 0]);
	}
}
