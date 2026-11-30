//! Presenting to a `CAMetalLayer` ([`Surface`], [`Drawable`]).

use std::{
	ffi::c_void,
	fmt,
	ptr::NonNull,
	sync::{
		Arc,
		atomic::{AtomicBool, Ordering},
	},
};

use objc2::{ClassType, Message, rc::autoreleasepool, runtime::ProtocolObject};
use objc2_core_foundation::CGSize;
use objc2_foundation::NSObjectProtocol;
use objc2_metal::{MTLDrawable, MTLPixelFormat};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};

use super::{Metal, Obj, device::Shared, resources::Texture};
use crate::gpu::{
	backend,
	types::{Acquired, Error, Format, Pacing, SurfaceCaps, SurfaceConfig},
};

/// A `CAMetalLayer` presenting the frames of a window.
pub struct Surface {
	shared:    Arc<Shared>,
	layer:     Obj<CAMetalLayer>,
	/// A drawable of the layer was presented. Until then every drawable is
	/// free, so the window's first frame presents whether or not the window
	/// shows yet.
	presented: Arc<AtomicBool>,
}

impl fmt::Debug for Surface {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Surface")
			.field("layer", &self.layer)
			.finish_non_exhaustive()
	}
}

impl Surface {
	/// A surface presenting to the `CAMetalLayer` at `layer`.
	///
	/// # Safety
	/// `layer` is a live `CAMetalLayer` that outlives the surface.
	pub(super) unsafe fn new(shared: &Arc<Shared>, layer: NonNull<c_void>) -> Result<Self, Error> {
		// SAFETY: the caller's contract: a live layer.
		let layer = unsafe { layer.cast::<CAMetalLayer>().as_ref() };
		if !layer.isKindOfClass(CAMetalLayer::class()) {
			return Err(Error::CreateSurface(
				stencil_i18n::tr!("error.the_layer_is_not_a_cametallayer").into_owned(),
			));
		}
		Ok(Self {
			shared:    Arc::clone(shared),
			layer:     Obj(layer.retain()),
			presented: Arc::new(AtomicBool::new(false)),
		})
	}

	/// Whether the window showing the layer is occluded (macOS): drawables
	/// presented to an occluded window never come back, and the next one
	/// would take the full second's timeout. Only once the layer presented,
	/// as a never-presented layer has every drawable free.
	#[cfg(target_os = "macos")]
	fn occluded(&self) -> bool {
		if !self.presented.load(Ordering::Relaxed) {
			return false;
		}
		/// `NSWindowOcclusionStateVisible`.
		const VISIBLE: usize = 1 << 1;
		autoreleasepool(|_| {
			// The first layer up with a delegate is the view backing it.
			use objc2::rc::Retained;
			let mut layer = Some(Retained::into_super(Retained::clone(&self.layer.0)));
			while let Some(current) = layer {
				if let Some(delegate) = current.delegate() {
					// Another kind of delegate (not a view) leaves the window
					// unknown: never occluded.
					if !delegate.respondsToSelector(objc2::sel!(window)) {
						return false;
					}
					// SAFETY: a layer's delegate that answers `window` is its
					// `NSView`, whose `window` is an `NSWindow` or nil.
					let window: Option<Retained<objc2::runtime::NSObject>> =
						unsafe { objc2::msg_send![&*delegate, window] };
					return window.is_some_and(|window| {
						// SAFETY: `occlusionState` is an `NSUInteger` of
						// `NSWindow`.
						let state: usize = unsafe { objc2::msg_send![&*window, occlusionState] };
						state & VISIBLE == 0
					});
				}
				layer = current.superlayer();
			}
			false
		})
	}

	#[cfg(not(target_os = "macos"))]
	const fn occluded(&self) -> bool {
		false
	}
}

impl backend::Surface<Metal> for Surface {
	fn caps(&self) -> SurfaceCaps {
		SurfaceCaps {
			// A CAMetalLayer takes BGRA, not RGBA, among 8-bit formats.
			formats:     vec![Format::Bgra8],
			pacings:     if cfg!(target_os = "macos") {
				vec![Pacing::Fifo, Pacing::Immediate]
			} else {
				vec![Pacing::Fifo]
			},
			translucent: true,
		}
	}

	fn configure(&mut self, config: &SurfaceConfig) -> Result<(), Error> {
		let layer = &self.layer;
		let [width, height] = config.size;
		// The one 8-bit format a CAMetalLayer takes (`caps`).
		debug_assert_eq!(config.format, Format::Bgra8, "a CAMetalLayer presents BGRA");
		layer.setDevice(Some(&self.shared.raw));
		layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
		// Drawables are only rendered into: the fastest kind.
		layer.setFramebufferOnly(true);
		layer.setOpaque(config.opaque);
		// The layer's default: its contents are sRGB-encoded.
		layer.setColorspace(None);
		layer.setMaximumDrawableCount((config.latency + 1).clamp(2, 3) as usize);
		layer.setDrawableSize(CGSize::new(f64::from(width), f64::from(height)));
		// A drawable within a second, or none: never a frozen thread.
		layer.setAllowsNextDrawableTimeout(true);
		#[cfg(target_os = "macos")]
		layer.setDisplaySyncEnabled(config.pacing != Pacing::Immediate);
		Ok(())
	}

	fn acquire(&mut self) -> Acquired<Drawable> {
		if self.occluded() {
			return Acquired::Occluded;
		}
		autoreleasepool(|_| {
			let Some(drawable) = self.layer.nextDrawable() else {
				return Acquired::Timeout;
			};
			let texture = Texture::from_raw(Obj(drawable.texture()), Format::Bgra8);
			Acquired::Ready(Drawable {
				raw: Obj(ProtocolObject::from_retained(drawable)),
				texture,
				layer: Obj::clone(&self.layer),
				presented: Arc::clone(&self.presented),
			})
		})
	}
}

/// One drawable of a layer: rendered into, then presented by a submission.
pub struct Drawable {
	raw:       Obj<ProtocolObject<dyn MTLDrawable>>,
	texture:   Texture,
	layer:     Obj<CAMetalLayer>,
	presented: Arc<AtomicBool>,
}

impl fmt::Debug for Drawable {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("Drawable")
			.field("texture", &self.texture)
			.finish_non_exhaustive()
	}
}

impl Drawable {
	/// The Metal drawable.
	pub(super) fn raw(&self) -> &ProtocolObject<dyn MTLDrawable> {
		&self.raw
	}

	/// Its layer, whose `presentsWithTransaction` says how to present it.
	pub(super) fn layer(&self) -> &CAMetalLayer {
		&self.layer
	}

	/// It is being presented: its layer presented a drawable.
	pub(super) fn presented(&self) {
		self.presented.store(true, Ordering::Relaxed);
	}
}

impl backend::Drawable<Metal> for Drawable {
	fn texture(&self) -> Texture {
		self.texture.clone()
	}
}
