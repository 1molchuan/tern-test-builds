//! Windows' presentation ([`Surface`]): a flip-model swapchain made for
//! composition, on a `DirectComposition` visual over the window's client
//! area, below its child windows (web views), with premultiplied alpha
//! unless the configuration is opaque. Frames are paced by the swapchain's
//! frame latency waitable object; presenting is part of
//! [`Device::submit`](crate::gpu::backend::Device::submit).
//!
//! Where composition fails (no `DirectComposition` device, target or
//! composition swapchain: old drivers, some virtual machines), the surface
//! logs it once and presents with a flip-model swapchain of the window
//! itself (`CreateSwapChainForHwnd`), alpha ignored, and reports no
//! translucency: the window is opaque, everything else (pacing, the
//! waitable, tearing, resize, occlusion, device removal) as before.
//!
//! The host decides `WS_EX_NOREDIRECTIONBITMAP` before the surface exists,
//! from the window's options: `stencil-window` keeps the redirection
//! surface (`WindowOptions::opaque`) on every window of a process that
//! draws with OpenGL ([`crate::translucent_windows`]), and otherwise gives
//! translucent windows (a material, bare chrome) none. A window without one
//! that falls back here still shows the frames, which DWM takes from the
//! flip-model swapchain rather than a redirection surface, opaque over the
//! material (unverified on Windows).

use std::sync::{
	Arc,
	atomic::{AtomicBool, AtomicU32, Ordering},
};

use windows::{
	Win32::{
		Foundation::{
			CloseHandle, DXGI_STATUS_OCCLUDED, E_FAIL, HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT,
		},
		Graphics::{
			Direct3D11::ID3D11Texture2D,
			DirectComposition::{
				DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
			},
			Dxgi::{
				Common::{
					DXGI_ALPHA_MODE, DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT,
					DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
				},
				DXGI_MWA_NO_ALT_ENTER, DXGI_PRESENT, DXGI_PRESENT_ALLOW_TEARING, DXGI_PRESENT_TEST,
				DXGI_SCALING_STRETCH, DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG,
				DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING, DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT,
				DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIDevice,
				IDXGIOutput, IDXGISwapChain1, IDXGISwapChain2,
			},
		},
		System::Threading::WaitForSingleObjectEx,
	},
	core::{IUnknown, Interface},
};

use super::{
	Direct3D11,
	device::Shared,
	resources::{Texture, dxgi_format},
};
use crate::gpu::{
	backend,
	types::{Acquired, Error, Format, Pacing, SurfaceCaps, SurfaceConfig},
};

/// A swapchain and how its frames are presented, shared with its drawables.
#[derive(Debug)]
pub(super) struct Chain {
	raw:      IDXGISwapChain2,
	/// It was made with `DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING`.
	tearing:  bool,
	/// `Present`'s sync interval.
	interval: AtomicU32,
	/// `Present`'s flags.
	flags:    AtomicU32,
	/// The last present found the window occluded.
	occluded: AtomicBool,
	/// A frame was waited for and not presented yet.
	waited:   AtomicBool,
}

/// The frame latency waitable object of a swapchain, closed with it.
#[derive(Debug)]
struct Waitable(HANDLE);

impl Drop for Waitable {
	fn drop(&mut self) {
		// SAFETY: the handle `GetFrameLatencyWaitableObject` gave, closed
		// once.
		let _ = unsafe { CloseHandle(self.0) };
	}
}

/// A configured swapchain.
#[derive(Debug)]
struct Swap {
	chain:    Arc<Chain>,
	waitable: Waitable,
	alpha:    DXGI_ALPHA_MODE,
	/// Its back buffer: `GetBuffer(0)` is always the one to render into.
	texture:  Texture,
}

/// The `DirectComposition` tree a composition swapchain shows on: a visual
/// over the window's client area, below its child windows.
#[derive(Debug)]
struct Composition {
	device:  IDCompositionDevice,
	/// Holds the visual over the window.
	_target: IDCompositionTarget,
	visual:  IDCompositionVisual,
}

impl Composition {
	/// The tree over `hwnd`, once a composition swapchain proves possible;
	/// the caller holds the context's lock (`DirectComposition` may use the
	/// device's immediate context).
	fn new(shared: &Shared, hwnd: HWND) -> windows::core::Result<Self> {
		let dxgi = shared.device.cast::<IDXGIDevice>()?;
		// SAFETY: a composition device for the renderer's device; `hwnd` is
		// a live window that outlives the surface (the caller's promise);
		// the visual is this device's. The probe swapchain is released
		// unused.
		unsafe {
			let device = DCompositionCreateDevice::<_, IDCompositionDevice>(&dxgi)?;
			let target = device.CreateTargetForHwnd(hwnd, false)?;
			let visual = device.CreateVisual()?;
			target.SetRoot(&visual)?;
			device.Commit()?;
			let probe = DXGI_SWAP_CHAIN_DESC1 {
				Width:       8,
				Height:      8,
				Format:      DXGI_FORMAT_B8G8R8A8_UNORM,
				Stereo:      false.into(),
				SampleDesc:  DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
				BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
				BufferCount: 2,
				Scaling:     DXGI_SCALING_STRETCH,
				SwapEffect:  DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
				AlphaMode:   DXGI_ALPHA_MODE_PREMULTIPLIED,
				Flags:       0,
			};
			shared.factory.CreateSwapChainForComposition(
				&shared.device,
				&probe,
				None::<&IDXGIOutput>,
			)?;
			Ok(Self { device, _target: target, visual })
		}
	}

	/// Shows `chain` on the visual.
	fn show(&self, chain: &IDXGISwapChain2) -> windows::core::Result<()> {
		// SAFETY: the swapchain becomes the visual's content, shown once
		// committed.
		unsafe {
			self.visual.SetContent(chain)?;
			self.device.Commit()
		}
	}
}

impl Drop for Composition {
	fn drop(&mut self) {
		// SAFETY: detaches the swapchain from the visual before both go.
		unsafe {
			let _ = self.visual.SetContent(None::<&IUnknown>);
			let _ = self.device.Commit();
		}
	}
}

/// A swapchain of `desc`, made by `make`: tearing where `tearing` (and
/// without, clearing it, where the system refuses one that tears), always
/// with a frame latency waitable object.
fn made_with(
	tearing: &mut bool,
	mut desc: DXGI_SWAP_CHAIN_DESC1,
	make: impl Fn(&DXGI_SWAP_CHAIN_DESC1) -> windows::core::Result<IDXGISwapChain1>,
) -> windows::core::Result<IDXGISwapChain2> {
	let waitable = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT.0 as u32;
	desc.Flags = if *tearing {
		waitable | DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32
	} else {
		waitable
	};
	let raw = match make(&desc) {
		Ok(raw) => raw,
		Err(error) if *tearing => {
			tracing::warn!(%error, "no tearing swapchain; presenting without tearing");
			*tearing = false;
			desc.Flags = waitable;
			make(&desc)?
		},
		Err(error) => return Err(error),
	};
	raw.cast::<IDXGISwapChain2>()
}

/// A window's presentation target.
#[derive(Debug)]
pub struct Surface {
	shared:      Arc<Shared>,
	hwnd:        HWND,
	/// The composition tree; `None` where composition failed and the
	/// window presents opaque with a swapchain of its own.
	composition: Option<Composition>,
	swap:        Option<Swap>,
	/// Swapchains may tear (`Pacing::Immediate`).
	tearing:     bool,
	/// The last wait for a frame timed out: the next ones only poll, so a
	/// window whose frames never come back (hidden, the compositor stalled)
	/// costs its thread one second, not one per frame.
	starved:     bool,
}

impl Surface {
	/// A surface over `hwnd`'s client area, below its child windows; over
	/// the window itself, opaque, where composition fails.
	pub(super) fn new(shared: &Arc<Shared>, hwnd: HWND) -> Self {
		let composition = {
			let _immediate = shared.immediate.lock();
			Composition::new(shared, hwnd)
		};
		let composition = match composition {
			Ok(composition) => Some(composition),
			Err(error) => {
				tracing::warn!(%error, "no DirectComposition: the window presents opaque");
				None
			},
		};
		Self {
			shared: Arc::clone(shared),
			hwnd,
			composition,
			swap: None,
			tearing: shared.tearing,
			starved: false,
		}
	}

	/// A swapchain of `desc` on the composition visual; where that fails,
	/// one of the window itself, opaque, from then on. The caller holds the
	/// context's lock.
	fn create(
		&mut self,
		mut desc: DXGI_SWAP_CHAIN_DESC1,
	) -> windows::core::Result<(Arc<Chain>, Waitable)> {
		let shared = Arc::clone(&self.shared);
		let composed = self.composition.as_ref().map(|composition| {
			made_with(&mut self.tearing, desc, |desc| {
				// SAFETY: a complete description for the renderer's device.
				unsafe {
					shared.factory.CreateSwapChainForComposition(
						&shared.device,
						desc,
						None::<&IDXGIOutput>,
					)
				}
			})
			.and_then(|raw| composition.show(&raw).map(|()| raw))
		});
		let raw = match composed {
			Some(Ok(raw)) => raw,
			composed => {
				if let Some(Err(error)) = composed {
					tracing::warn!(%error, "no composition swapchain: the window presents opaque");
				}
				self.composition = None;
				desc.AlphaMode = DXGI_ALPHA_MODE_IGNORE;
				let hwnd = self.hwnd;
				let raw = made_with(&mut self.tearing, desc, |desc| {
					// SAFETY: a complete description for the renderer's
					// device; `hwnd` is live (`Surface::new`'s promise).
					unsafe {
						shared.factory.CreateSwapChainForHwnd(
							&shared.device,
							hwnd,
							desc,
							None,
							None::<&IDXGIOutput>,
						)
					}
				})?;
				// SAFETY: the window's own swapchain; Alt+Enter stays the
				// host's (no exclusive fullscreen). A refusal changes nothing
				// the renderer relies on.
				let _ = unsafe {
					shared
						.factory
						.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER)
				};
				raw
			},
		};
		// SAFETY: its waitable handle is owned by `Waitable`.
		let waitable = Waitable(unsafe { raw.GetFrameLatencyWaitableObject() });
		let chain = Chain {
			raw,
			tearing: self.tearing,
			interval: AtomicU32::new(1),
			flags: AtomicU32::new(0),
			occluded: AtomicBool::new(false),
			waited: AtomicBool::new(false),
		};
		Ok((Arc::new(chain), waitable))
	}

	/// The swapchain of `config` and its back buffer: the old one resized
	/// where its alpha mode stays, else a new one.
	fn swap(
		&mut self,
		config: &SurfaceConfig,
		format: DXGI_FORMAT,
		alpha: DXGI_ALPHA_MODE,
	) -> windows::core::Result<Swap> {
		let [width, height] = config.size;
		let buffers = (config.latency + 1).clamp(2, 4);
		let (chain, waitable) = match self.swap.take() {
			Some(Swap { chain, waitable, alpha: old, texture }) if old == alpha => {
				drop(texture);
				// The flags it was made with, which a resize keeps.
				let flags: DXGI_SWAP_CHAIN_FLAG = if chain.tearing {
					DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT
						| DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING
				} else {
					DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT
				};
				// SAFETY: no reference to its buffers is left (the drawable
				// is back, the context cleared).
				unsafe {
					chain
						.raw
						.ResizeBuffers(buffers, width, height, format, flags)
				}?;
				(chain, waitable)
			},
			_ => self.create(DXGI_SWAP_CHAIN_DESC1 {
				Width:       width,
				Height:      height,
				Format:      format,
				Stereo:      false.into(),
				SampleDesc:  DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
				BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
				BufferCount: buffers,
				Scaling:     DXGI_SCALING_STRETCH,
				SwapEffect:  DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
				AlphaMode:   alpha,
				Flags:       0,
			})?,
		};
		let (interval, flags) = match config.pacing {
			Pacing::Fifo => (1, DXGI_PRESENT(0)),
			Pacing::Mailbox => (0, DXGI_PRESENT(0)),
			Pacing::Immediate if chain.tearing => (0, DXGI_PRESENT_ALLOW_TEARING),
			Pacing::Immediate => (0, DXGI_PRESENT(0)),
		};
		chain.interval.store(interval, Ordering::Relaxed);
		chain.flags.store(flags.0, Ordering::Relaxed);
		// SAFETY: plain swapchain calls; the view is of its back buffer.
		let texture = unsafe {
			chain.raw.SetMaximumFrameLatency(config.latency)?;
			let raw = chain.raw.GetBuffer::<ID3D11Texture2D>(0)?;
			let mut rtv = None;
			self
				.shared
				.device
				.CreateRenderTargetView(&raw, None, Some(&mut rtv))?;
			let rtv = rtv.ok_or_else(|| windows::core::Error::from_hresult(E_FAIL))?;
			Texture::back_buffer(raw, rtv, config.format, config.size)
		};
		// A window's own swapchain ignores alpha.
		let alpha = if self.composition.is_some() {
			alpha
		} else {
			DXGI_ALPHA_MODE_IGNORE
		};
		Ok(Swap { chain, waitable, alpha, texture })
	}
}

impl backend::Surface<Direct3D11> for Surface {
	fn caps(&self) -> SurfaceCaps {
		let mut pacings = vec![Pacing::Fifo, Pacing::Mailbox];
		if self.tearing {
			pacings.push(Pacing::Immediate);
		}
		SurfaceCaps {
			formats: vec![Format::Bgra8, Format::Rgba8],
			pacings,
			translucent: self.composition.is_some(),
		}
	}

	fn configure(&mut self, config: &SurfaceConfig) -> Result<(), Error> {
		self.shared.live()?;
		let shared = Arc::clone(&self.shared);
		// The swapchain's calls go with the context's, under its lock; and
		// nothing may hold the old back buffer through the context (its
		// bindings, or its deferred destruction until a flush).
		let immediate = shared.immediate.lock();
		// SAFETY: plain context calls under its lock.
		unsafe {
			immediate.context.ClearState();
			immediate.context.Flush();
		}
		let format = dxgi_format(config.format);
		let alpha = if config.opaque || self.composition.is_none() {
			DXGI_ALPHA_MODE_IGNORE
		} else {
			DXGI_ALPHA_MODE_PREMULTIPLIED
		};
		let swap = self.swap(config, format, alpha);
		drop(immediate);
		self.swap = Some(swap.map_err(|error| shared.error("surface configuration", &error))?);
		self.starved = false;
		Ok(())
	}

	fn acquire(&mut self) -> Acquired<Drawable> {
		if self.shared.gone() {
			return Acquired::Lost;
		}
		let Some(swap) = &self.swap else {
			return Acquired::Outdated;
		};
		let chain = &swap.chain;
		if chain.occluded.load(Ordering::Relaxed) {
			let tested = {
				let _immediate = self.shared.immediate.lock();
				// SAFETY: a test present, which shows nothing; under the
				// context's lock, as every present.
				unsafe { chain.raw.Present(0, DXGI_PRESENT_TEST) }
			};
			if tested == DXGI_STATUS_OCCLUDED {
				return Acquired::Occluded;
			}
			chain.occluded.store(false, Ordering::Relaxed);
		}
		if !chain.waited.load(Ordering::Acquire) {
			let timeout = if self.starved { 0 } else { 1000 };
			// SAFETY: the swapchain's live waitable handle; no lock is held.
			let waited = unsafe { WaitForSingleObjectEx(swap.waitable.0, timeout, false) };
			if waited == WAIT_TIMEOUT {
				self.starved = true;
				return Acquired::Timeout;
			}
			if waited != WAIT_OBJECT_0 {
				return Acquired::Lost;
			}
			self.starved = false;
			chain.waited.store(true, Ordering::Release);
		}
		Acquired::Ready(Drawable { chain: Arc::clone(chain), texture: swap.texture.clone() })
	}
}

impl Drop for Surface {
	fn drop(&mut self) {
		// The visual lets go of the swapchain (`Composition`'s drop), then
		// the swapchain's last references go, all under the context's lock
		// as every composition commit.
		let _immediate = self.shared.immediate.lock();
		drop(self.composition.take());
		drop(self.swap.take());
	}
}

/// One frame of a surface.
#[derive(Debug)]
pub struct Drawable {
	chain:   Arc<Chain>,
	texture: Texture,
}

impl backend::Drawable<Direct3D11> for Drawable {
	fn texture(&self) -> Texture {
		self.texture.clone()
	}
}

/// Presents `drawable`, as its surface paces it; the caller holds the
/// context's lock.
pub(super) fn present(shared: &Shared, drawable: &Drawable) -> Result<(), Error> {
	let chain = &drawable.chain;
	let interval = chain.interval.load(Ordering::Relaxed);
	let flags = DXGI_PRESENT(chain.flags.load(Ordering::Relaxed));
	// SAFETY: the swapchain's back buffer was rendered into by the work just
	// replayed.
	let code = unsafe { chain.raw.Present(interval, flags) };
	chain.waited.store(false, Ordering::Release);
	if code == DXGI_STATUS_OCCLUDED {
		chain.occluded.store(true, Ordering::Relaxed);
		return Ok(());
	}
	code.ok().map_err(|error| shared.error("present", &error))
}
