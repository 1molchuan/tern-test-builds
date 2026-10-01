//! The Apple hosts' `CAMetalLayer` ([`MetalLayer`]): it counts the drawables
//! Core Animation still holds, so the frame clock can skip a refresh instead
//! of blocking in `nextDrawable`.
//!
//! With display sync on (vsync), a presented drawable stays queued until
//! Core Animation shows it, and the one on screen stays until the next one
//! replaces it. Once all `maximumDrawableCount` drawables are held,
//! `nextDrawable` blocks the calling thread (the main thread) until one comes
//! back: up to a second, and without end under wgpu, which turns the layer's
//! timeout off. Whenever the display takes frames slower than the display link
//! asks for them, input then queues behind those waits with no CPU in use.
//! [`MetalLayer::can_present`] says whether a drawable is free.

use std::{
	ptr::NonNull,
	sync::Arc,
	time::{Duration, Instant},
};

use block2::RcBlock;
use objc2::{
	ClassType, DefinedClass, define_class, msg_send,
	rc::{Allocated, Retained},
	runtime::{AnyObject, NSObjectProtocol},
};
use objc2_foundation::NSObject;
use objc2_quartz_core::{CALayer, CAMetalLayer};
use parking_lot::Mutex;

/// How long the count may stand still at the limit before it is no longer
/// trusted (a presented handler that never ran), so a drawable is asked for
/// anyway; the surface keeps the layer's own one-second timeout for that
/// case.
const STALL: Duration = Duration::from_secs(1);

/// Drawables handed out and not yet shown, shared with their presented
/// handlers (which run on a Metal thread).
#[derive(Debug)]
pub struct Drawables(Mutex<Held>);

/// [`Drawables`]' count.
#[derive(Debug)]
struct Held {
	/// Drawables handed out whose presented handler has not run.
	queued:   usize,
	/// When the count last changed.
	progress: Instant,
}

impl Default for Drawables {
	fn default() -> Self {
		Self(Mutex::new(Held { queued: 0, progress: Instant::now() }))
	}
}

impl Drawables {
	/// Counts `drawable` until its presented handler runs (Core Animation
	/// showed it); a handler that never runs is covered by [`STALL`].
	fn track(self: &Arc<Self>, drawable: &AnyObject) {
		{
			let mut held = self.0.lock();
			held.queued += 1;
			held.progress = Instant::now();
		}
		let drawables = Arc::clone(self);
		let handler = RcBlock::new(move |_: NonNull<AnyObject>| {
			let mut held = drawables.0.lock();
			held.queued = held.queued.saturating_sub(1);
			held.progress = Instant::now();
		});
		// SAFETY: `drawable` is the `id<MTLDrawable>` `nextDrawable` returned;
		// `addPresentedHandler:` takes an `MTLDrawablePresentedHandler`
		// (`void (^)(id<MTLDrawable>)`), which the block matches and copies.
		let () = unsafe { msg_send![drawable, addPresentedHandler: &*handler] };
	}
}

define_class!(
	// SAFETY:
	// - CAMetalLayer may be subclassed and has no subclassing requirements.
	// - `MetalLayer` does not implement `Drop`.
	#[unsafe(super(CAMetalLayer, CALayer, NSObject))]
	#[ivars = Arc<Drawables>]
	pub struct MetalLayer;

	// SAFETY: `NSObjectProtocol` has no safety requirements.
	unsafe impl NSObjectProtocol for MetalLayer {}

	// SAFETY: each method matches the Core Animation declaration of its
	// selector and calls the superclass's implementation.
	impl MetalLayer {
		// UIKit makes a view's layer from `layerClass` with `init`.
		#[unsafe(method_id(init))]
		fn init(this: Allocated<Self>) -> Option<Retained<Self>> {
			let this = this.set_ivars(Arc::default());
			// SAFETY: CALayer's designated initializer.
			unsafe { msg_send![super(this), init] }
		}

		// Core Animation copies layers (presentation layers) with
		// `initWithLayer:`; a copy hands out no drawables of its own.
		#[unsafe(method_id(initWithLayer:))]
		fn init_with_layer(this: Allocated<Self>, layer: &AnyObject) -> Option<Retained<Self>> {
			let this = this.set_ivars(Arc::default());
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
		// SAFETY: `new` is `alloc` + `init`, which `MetalLayer` overrides to
		// set its ivars.
		unsafe { msg_send![Self::class(), new] }
	}

	/// Whether `nextDrawable` would return without waiting: fewer drawables
	/// held than the layer allows, counting the one on screen. A count stuck
	/// at the limit for [`STALL`] is not trusted.
	pub fn can_present(&self) -> bool {
		let held = self.ivars().0.lock();
		held.queued + 1 < self.maximumDrawableCount() || held.progress.elapsed() >= STALL
	}
}

/// [`MetalLayer::can_present`] of `layer`, true for a layer of another class.
pub fn can_present(layer: &CAMetalLayer) -> bool {
	layer
		.downcast_ref::<MetalLayer>()
		.is_none_or(MetalLayer::can_present)
}
