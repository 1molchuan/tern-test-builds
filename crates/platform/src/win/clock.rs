//! The host clock (`QueryPerformanceCounter`) and the [`Pacer`], the frame
//! clock: a thread that waits for each composition (`DwmFlush`) while frames
//! are wanted and posts one tick per display refresh to the window, like a
//! paused-when-idle `CADisplayLink`.

use std::{
	mem, ptr,
	sync::{
		Arc, LazyLock, OnceLock,
		atomic::{AtomicBool, AtomicU64, Ordering},
	},
	thread::{self, Thread},
	time::Duration,
};

use stencil_thread::{Builder, Qos};
use windows_sys::Win32::{
	Foundation::HWND,
	Graphics::{
		Dwm::{DWM_TIMING_INFO, DwmFlush, DwmGetCompositionTimingInfo},
		Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW},
	},
	System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
	UI::WindowsAndMessaging::PostMessageW,
};

/// Refresh interval assumed when the system reports none (60 Hz).
const FALLBACK_PERIOD: f64 = 1.0 / 60.0;

/// `QueryPerformanceCounter` ticks per second.
static FREQUENCY: LazyLock<f64> = LazyLock::new(|| {
	let mut frequency = 0;
	// SAFETY: writes the frequency to a valid `i64`; never fails on Windows XP
	// and later.
	unsafe { QueryPerformanceFrequency(&mut frequency) };
	frequency as f64
});

/// Current time in seconds on the `QueryPerformanceCounter` clock (the
/// clock DWM timing uses).
pub fn now() -> f64 {
	let mut count = 0;
	// SAFETY: writes the counter to a valid `i64`; never fails on Windows XP
	// and later.
	unsafe { QueryPerformanceCounter(&mut count) };
	count as f64 / *FREQUENCY
}

/// The display refresh interval in seconds: DWM's composition rate, else the
/// primary display mode's frequency, else 60 Hz.
pub(super) fn refresh_period() -> f64 {
	// SAFETY: `DWM_TIMING_INFO` is plain data; all-zero is valid.
	let mut timing: DWM_TIMING_INFO = unsafe { mem::zeroed() };
	timing.cbSize = mem::size_of::<DWM_TIMING_INFO>() as u32;
	// SAFETY: a null window asks for the desktop's composition timing (the
	// only accepted value since Windows 8.1); `timing` is sized.
	let composed = unsafe { DwmGetCompositionTimingInfo(ptr::null_mut(), &mut timing) } >= 0;
	if composed && timing.qpcRefreshPeriod > 0 {
		return timing.qpcRefreshPeriod as f64 / *FREQUENCY;
	}
	// SAFETY: `DEVMODEW` is plain data; all-zero is valid.
	let mut mode: DEVMODEW = unsafe { mem::zeroed() };
	mode.dmSize = mem::size_of::<DEVMODEW>() as u16;
	// SAFETY: a null device name means the primary display; `mode` is sized.
	let listed = unsafe { EnumDisplaySettingsW(ptr::null(), ENUM_CURRENT_SETTINGS, &mut mode) } != 0;
	if listed && mode.dmDisplayFrequency > 1 {
		1.0 / f64::from(mode.dmDisplayFrequency)
	} else {
		FALLBACK_PERIOD
	}
}

/// The frame clock shared by the window's thread and the pacing thread.
pub struct Pacer {
	/// The window ticks are posted to.
	hwnd:    isize,
	/// The message posted per refresh.
	message: u32,
	/// The window wants ticks; the thread parks while this is off.
	wanted:  AtomicBool,
	/// A tick is posted and not yet handled (ticks never pile up).
	posted:  AtomicBool,
	/// The window is gone; the thread exits.
	stopped: AtomicBool,
	/// Refresh interval in seconds (`f64` bits).
	period:  AtomicU64,
	/// The pacing thread, for unparking.
	thread:  OnceLock<Thread>,
}

impl Pacer {
	/// Starts the (idle) pacing thread for `hwnd`, which receives `message`
	/// once per display refresh while ticks are [wanted](Self::want).
	pub fn start(hwnd: HWND, message: u32) -> Arc<Self> {
		let pacer = Arc::new(Self {
			hwnd: hwnd as isize,
			message,
			wanted: AtomicBool::new(false),
			posted: AtomicBool::new(false),
			stopped: AtomicBool::new(false),
			period: AtomicU64::new(refresh_period().to_bits()),
			thread: OnceLock::new(),
		});
		let worker = Arc::clone(&pacer);
		let handle = Builder::new("stencil-vsync", Qos::Interactive)
			.spawn(move || worker.run())
			.expect("spawning the frame pacing thread");
		let _ = pacer.thread.set(handle.thread().clone());
		pacer
	}

	/// Turns ticks on or off.
	pub fn want(&self, on: bool) {
		if !on {
			self.wanted.store(false, Ordering::Relaxed);
		} else if !self.wanted.swap(true, Ordering::AcqRel)
			&& let Some(thread) = self.thread.get()
		{
			thread.unpark();
		}
	}

	/// The posted tick arrived; the next refresh may post another.
	pub fn ticked(&self) {
		self.posted.store(false, Ordering::Release);
	}

	/// The last measured refresh interval in seconds.
	pub fn period(&self) -> f64 {
		f64::from_bits(self.period.load(Ordering::Relaxed))
	}

	/// Ends the thread (the window is being destroyed).
	pub fn stop(&self) {
		self.stopped.store(true, Ordering::Release);
		if let Some(thread) = self.thread.get() {
			thread.unpark();
		}
	}

	/// Thread body: while ticks are wanted, wait for the next composition and
	/// post a tick unless one is still pending; park otherwise. `DwmFlush`
	/// returning early (composition idle, or no DWM) is padded to a full
	/// refresh so the window never ticks faster than the display.
	fn run(&self) {
		tracing::debug!("frame pacing started");
		loop {
			if self.stopped.load(Ordering::Acquire) {
				tracing::debug!("frame pacing stopped");
				return;
			}
			if !self.wanted.load(Ordering::Acquire) {
				thread::park();
				// The window may have moved to another display meanwhile.
				self
					.period
					.store(refresh_period().to_bits(), Ordering::Relaxed);
				continue;
			}
			let period = self.period();
			let start = now();
			// SAFETY: no arguments; blocks until the next composition.
			let flushed = unsafe { DwmFlush() } >= 0;
			let elapsed = now() - start;
			if !flushed || elapsed < period / 4.0 {
				thread::sleep(Duration::from_secs_f64((period - elapsed).max(0.0)));
			}
			if !self.posted.swap(true, Ordering::AcqRel) {
				// SAFETY: posting to a window handle is thread-safe.
				let posted = unsafe { PostMessageW(self.hwnd as HWND, self.message, 0, 0) } != 0;
				if !posted {
					tracing::debug!("frame pacing stopped, window gone");
					return;
				}
			}
		}
	}
}
