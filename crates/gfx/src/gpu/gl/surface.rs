//! Window surfaces: an EGL window surface per window and a texture frames
//! render into, blitted into the window's back buffer upside down (GL's
//! window origin is bottom-left, the renderer's top-left) as the frame is
//! submitted, then swapped.
//!
//! # Frames ahead
//!
//! A present is *outstanding* from the [`Device::submit`] that hands it
//! over until the device's thread is done with it: its swap returned, or
//! the thread dropped it (a lost surface or device, the thread stopping).
//! The drawable carries it, and dropping it there ends it.
//!
//! **Invariant:** at most `latency + 1` presents of a surface are
//! outstanding, `latency` its configured [`SurfaceConfig::latency`] (1 to
//! 3). A submit that presents waits, without deadline, while more than
//! `latency` are; so with one outstanding the next frame is handed over at
//! once (the frame ahead the renderer's courier relies on), and a slow
//! device or a swap the display holds back stops the submitting thread
//! rather than queueing command lists, uploads and resources without end.
//! The wait is in `submit` rather than in [`Surface::acquire`]: the
//! submission is what queues the frame's work, and the drawable is one
//! texture handed out again at once, so acquiring commits nothing.
//!
//! Nothing else waits on outstanding presents: a reconfigure (no drawable
//! is out then) and dropping the surface or the device do not. A swap
//! never returning would hold its frame for good; Wayland, whose swaps at
//! interval 1 wait for the compositor's frame callback (never sent to a
//! hidden window), therefore always swaps at interval 0 ([`interval`]).
//!
//! [`Device::submit`]: crate::gpu::backend::Device::submit

use std::sync::{
	Arc,
	atomic::{AtomicBool, AtomicU32, Ordering},
};

use parking_lot::{Condvar, Mutex};

use super::{
	Gl,
	conv::Kind,
	platform::{Platform, Window, WindowConfig, WindowSurface},
	resources::{GlTexture, Name, TextureInner, Tx},
	worker::Msg,
};
use crate::gpu::{
	backend::{Drawable, Surface},
	types::{Acquired, Error, Format, Pacing, SurfaceCaps, SurfaceConfig},
};

/// What a surface and the device's thread share.
#[derive(Debug)]
pub struct SurfaceState {
	/// The native window.
	pub window:   Window,
	/// How its EGL surfaces are made.
	pub config:   WindowConfig,
	/// A present or making it current failed: configure it again.
	pub lost:     AtomicBool,
	/// What the device's thread sets up and presents through.
	pub swap:     Mutex<Swap>,
	/// Presents more than one past this many outstanding wait.
	pub latency:  AtomicU32,
	/// Presents outstanding.
	pub presents: Mutex<u32>,
	/// Signalled as a present stops being outstanding.
	pub done:     Condvar,
}

impl SurfaceState {
	/// A surface of `window` made with `config`, unconfigured.
	pub fn new(window: Window, config: WindowConfig) -> Self {
		Self {
			window,
			config,
			lost: AtomicBool::new(false),
			swap: Mutex::new(Swap::default()),
			latency: AtomicU32::new(1),
			presents: Mutex::new(0),
			done: Condvar::new(),
		}
	}

	/// Waits while more than `latency` presents are outstanding, then
	/// counts one more.
	pub fn enter(&self) {
		let latency = self.latency.load(Ordering::Relaxed);
		let mut presents = self.presents.lock();
		while *presents > latency {
			self.done.wait(&mut presents);
		}
		*presents += 1;
	}

	/// A present stopped being outstanding.
	fn leave(&self) {
		let mut presents = self.presents.lock();
		*presents = presents.saturating_sub(1);
		self.done.notify_all();
	}
}

/// A configured surface, as the device's thread keeps it.
#[derive(Debug, Default)]
pub struct Swap {
	/// The EGL window surface.
	pub surface:  Option<WindowSurface>,
	/// The texture frames render into.
	pub texture:  Option<Arc<TextureInner>>,
	/// The swap interval its pacing asks for.
	pub interval: i32,
	/// The interval was not set on the EGL surface yet.
	pub pending:  bool,
	/// Alpha is ignored: the window's alpha is kept at 1.
	pub opaque:   bool,
}

/// The pacings a window offers: FIFO always, and with a swap interval of 0
/// the one it means there: Wayland's compositor, Android's `SurfaceFlinger`
/// and Windows' DWM show the newest whole frame (mailbox), X11 shows it at
/// once (immediate, tearing without a compositor).
#[must_use]
pub fn pacings(platform: Platform, intervals: (i32, i32)) -> Vec<Pacing> {
	#[cfg(target_os = "linux")]
	let tears = platform == Platform::Xcb;
	#[cfg(not(target_os = "linux"))]
	let tears = {
		let _ = platform;
		false
	};
	let mut pacings = vec![Pacing::Fifo];
	if intervals.0 == 0 {
		pacings.push(if tears {
			Pacing::Immediate
		} else {
			Pacing::Mailbox
		});
	}
	pacings
}

/// The swap interval of `pacing` within `intervals` on `platform`.
///
/// Wayland swaps at interval 0 whatever the pacing: its compositor never
/// tears and shows each frame at a refresh, the host paces frames on the
/// frame callbacks, and a swap at interval 1 waits for a callback a hidden
/// window never gets (Mesa), holding the device's thread for good.
#[must_use]
pub fn interval(pacing: Pacing, intervals: (i32, i32), platform: Platform) -> i32 {
	let wanted = match pacing {
		#[cfg(target_os = "linux")]
		_ if platform == Platform::Wayland => 0,
		Pacing::Fifo => 1,
		Pacing::Mailbox | Pacing::Immediate => 0,
	};
	#[cfg(not(target_os = "linux"))]
	let _ = platform;
	wanted.clamp(intervals.0, intervals.1.max(intervals.0))
}

/// A window's presentation target.
#[derive(Debug)]
pub struct GlSurface {
	pub(super) state:    Arc<SurfaceState>,
	pub(super) tx:       Tx,
	pub(super) platform: Platform,
	/// The texture of the current setup.
	pub(super) texture:  Option<GlTexture>,
}

impl Surface<Gl> for GlSurface {
	fn caps(&self) -> SurfaceCaps {
		SurfaceCaps {
			// Frames render into a texture of the device's own, so the
			// window's format does not show.
			formats:     vec![Format::Rgba8],
			pacings:     pacings(self.platform, self.state.config.intervals),
			translucent: self.state.config.translucent,
		}
	}

	fn configure(&mut self, config: &SurfaceConfig) -> Result<(), Error> {
		self.texture = None;
		self
			.state
			.latency
			.store(config.latency.clamp(1, 3), Ordering::Relaxed);
		let [width, height] = config.size;
		let texture = Arc::new(TextureInner {
			name:    Name::default(),
			kind:    Kind::Renderbuffer,
			format:  config.format,
			size:    [width, height],
			layers:  1,
			mips:    1,
			samples: 1,
			tx:      self.tx.clone(),
		});
		let gone = || Error::Gpu("the OpenGL device is gone".to_owned());
		let label = cfg!(debug_assertions).then(|| "surface frame".to_owned());
		self
			.tx
			.send(Msg::Texture(Arc::clone(&texture), label))
			.map_err(|_| gone())?;
		let (reply, answer) = flume::bounded(1);
		self
			.tx
			.send(Msg::Configure {
				surface: Arc::clone(&self.state),
				texture: Arc::clone(&texture),
				config: *config,
				reply,
			})
			.map_err(|_| gone())?;
		answer.recv().map_err(|_| gone())??;
		self.texture = Some(GlTexture(texture));
		Ok(())
	}

	fn acquire(&mut self) -> Acquired<GlDrawable> {
		if self.state.lost.load(Ordering::Acquire) {
			return Acquired::Lost;
		}
		match &self.texture {
			Some(texture) => Acquired::Ready(GlDrawable {
				surface:   Arc::clone(&self.state),
				texture:   texture.clone(),
				submitted: false,
			}),
			None => Acquired::Outdated,
		}
	}
}

impl Drop for GlSurface {
	fn drop(&mut self) {
		// The window may go as soon as this returns: its EGL surface goes
		// first.
		let (reply, answer) = flume::bounded(1);
		if self
			.tx
			.send(Msg::DropSurface { surface: Arc::clone(&self.state), reply })
			.is_ok()
		{
			let _ = answer.recv();
		}
	}
}

/// One frame of a surface.
#[derive(Debug)]
pub struct GlDrawable {
	pub(super) surface:   Arc<SurfaceState>,
	pub(super) texture:   GlTexture,
	/// Handed to [`Device::submit`](crate::gpu::backend::Device::submit):
	/// its present is outstanding until it drops.
	pub(super) submitted: bool,
}

impl GlDrawable {
	/// Hands its present over: waits while too many of its surface's are
	/// outstanding (the module's invariant).
	pub fn submit(&mut self) {
		if !self.submitted {
			self.surface.enter();
			self.submitted = true;
		}
	}
}

impl Drop for GlDrawable {
	fn drop(&mut self) {
		if self.submitted {
			self.surface.leave();
		}
	}
}

impl Drawable<Gl> for GlDrawable {
	fn texture(&self) -> GlTexture {
		self.texture.clone()
	}
}

#[cfg(test)]
mod tests {
	use super::{Pacing, Platform, interval, pacings};

	/// A platform whose interval 0 is a mailbox and which paces as asked.
	#[cfg(not(windows))]
	const PLAIN: Platform = Platform::Offscreen;
	/// A platform whose interval 0 is a mailbox and which paces as asked.
	#[cfg(windows)]
	const PLAIN: Platform = Platform::Win32;

	#[test]
	fn pacings_follow_the_swap_intervals() {
		assert_eq!(pacings(PLAIN, (1, 1)), [Pacing::Fifo]);
		assert_eq!(pacings(PLAIN, (0, 1)), [Pacing::Fifo, Pacing::Mailbox]);
		#[cfg(target_os = "linux")]
		assert_eq!(pacings(Platform::Xcb, (0, 10)), [Pacing::Fifo, Pacing::Immediate]);
		assert_eq!(interval(Pacing::Fifo, (0, 10), PLAIN), 1);
		assert_eq!(interval(Pacing::Mailbox, (0, 10), PLAIN), 0);
		assert_eq!(interval(Pacing::Immediate, (1, 1), PLAIN), 1);
		#[cfg(target_os = "linux")]
		assert_eq!(interval(Pacing::Fifo, (0, 10), Platform::Wayland), 0);
	}
}
