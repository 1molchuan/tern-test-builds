//! Frame timing shared by the drivers.
//!
//! Every drawn frame records its CPU
//! phases (and GPU time from timestamp queries when on). `STENCIL_PERF=1`
//! (or `=N` frames) prints p50/p95/max every 120 (N) frames to stderr; the
//! control protocol's `perf` returns the same summary since the last reset
//! as JSON.
//!
//! The window records display-link frames (their gaps show dropped frames).
//! The headless session records the frames the window would draw (after
//! input, a command, a due timer or an animating frame), rendered offscreen
//! exactly like a window frame, on its virtual 120 Hz clock; frames it skips
//! are counted as idle.

use serde_json::json;
use stencil_ui::gfx::FrameTimings;
use web_time::Instant;

/// Frames per printed report when `STENCIL_PERF` is `1`.
const REPORT_EVERY: usize = 120;
/// One display refresh at 120 Hz, in ms.
pub const REFRESH_MS: f64 = 1000.0 / 120.0;
/// Most expensive frames listed per summary.
const WORST: usize = 5;
/// Frames kept for `perf` between resets (five minutes at 120 Hz); later
/// frames are counted but not kept.
const KEEP: usize = 36_000;

/// CPU time of one frame's phases, in ms.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
	/// Input handling since the previous frame (event dispatch, handlers,
	/// forced style/layout).
	pub input:  f64,
	/// App tick (camera flights, agents' clock and frame loop).
	pub tick:   f64,
	/// Document update: animations, callbacks, style and layout.
	pub update: f64,
	/// Restyle time inside the frame (tick + update).
	pub style:  f64,
	/// Layout time inside the frame (tick + update).
	pub layout: f64,
	/// Display-list build (paint).
	pub paint:  f64,
	/// Renderer phases (plan, encode, acquire, present) and pass counts.
	pub gfx:    FrameTimings,
	/// Thread CPU time of the frame's main-thread work (input since the
	/// previous frame included): the phases above are wall time, which other
	/// processes competing for cores inflate; this is not.
	pub thread: f64,
}

/// CPU time the calling thread has run, in ms (`CLOCK_THREAD_CPUTIME_ID`).
#[cfg(target_os = "macos")]
pub fn thread_cpu_ms() -> f64 {
	/// `CLOCK_THREAD_CPUTIME_ID` in `<time.h>`.
	const CLOCK_THREAD_CPUTIME_ID: u32 = 16;
	unsafe extern "C" {
		/// libSystem's `clock_gettime_nsec_np`: nanoseconds on `clock`.
		safe fn clock_gettime_nsec_np(clock: u32) -> u64;
	}
	#[expect(
		clippy::cast_precision_loss,
		reason = "ns of thread CPU time fit an f64 exactly for centuries"
	)]
	let ns = clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID) as f64;
	ns / 1e6
}

/// Wall time in ms: the web exposes no thread CPU clock (the page's main
/// thread is the one doing the work), and Windows' (`GetThreadTimes`)
/// advances only at scheduler ticks, far coarser than a frame.
#[cfg(any(target_arch = "wasm32", windows))]
pub fn thread_cpu_ms() -> f64 {
	thread_local! {
		/// The clock's origin.
		static ORIGIN: Instant = Instant::now();
	}
	ORIGIN.with(|origin| origin.elapsed().as_secs_f64() * 1000.0)
}

impl Sample {
	/// The app's main-thread work: input, tick, update and paint (the
	/// renderer's phases excluded).
	fn app(&self) -> f64 {
		self.input + self.tick + self.update + self.paint
	}

	/// Main-thread CPU work, excluding the drawable wait.
	fn cpu(&self) -> f64 {
		self.input
			+ self.tick
			+ self.update
			+ self.paint
			+ self.gfx.plan_ms
			+ self.gfx.encode_ms
			+ self.gfx.present_ms
	}
}

/// A frame's sample plus the gap since the previous frame when that frame
/// asked for this one (continuous animation), in ms.
#[derive(Clone, Copy, Debug)]
struct Frame {
	/// Phase times.
	sample: Sample,
	/// Time since the previous frame of the same run (window only).
	gap:    Option<f64>,
}

/// Collected frames for one report.
#[derive(Debug, Default)]
struct Window {
	/// Drawn frames.
	frames: Vec<Frame>,
	/// GPU frame times (ms).
	gpu:    Vec<f64>,
	/// Frames the driver did not draw (nothing changed).
	idle:   u64,
	/// When collection started.
	since:  Option<Instant>,
}

impl Window {
	/// Adds one frame (up to [`KEEP`]).
	fn push(&mut self, frame: Frame, gpu: &[f64]) {
		self.since.get_or_insert_with(Instant::now);
		if self.frames.len() < KEEP {
			self.frames.push(frame);
			self.gpu.extend_from_slice(gpu);
		}
	}

	/// p50/p95/max of `values` in ms.
	fn stats(mut values: Vec<f64>) -> serde_json::Value {
		if values.is_empty() {
			return serde_json::Value::Null;
		}
		values.sort_by(f64::total_cmp);
		let at = |q: f64| {
			#[expect(
				clippy::cast_possible_truncation,
				clippy::cast_sign_loss,
				clippy::cast_precision_loss,
				reason = "a quantile index into a short list"
			)]
			let i = ((values.len() - 1) as f64 * q).round() as usize;
			(values[i] * 1000.0).round() / 1000.0
		};
		json!({ "p50": at(0.5), "p95": at(0.95), "max": at(1.0) })
	}

	/// The summary as JSON.
	fn summary(&self) -> serde_json::Value {
		let of =
			|f: fn(&Sample) -> f64| Self::stats(self.frames.iter().map(|x| f(&x.sample)).collect());
		let gaps: Vec<f64> = self.frames.iter().filter_map(|f| f.gap).collect();
		let secs = self.since.map_or(0.0, |s| s.elapsed().as_secs_f64());
		#[expect(clippy::cast_precision_loss, reason = "frame counts are small")]
		let (drawn, idle) = (self.frames.len() as f64, self.idle as f64);
		let mut worst: Vec<&Frame> = self.frames.iter().collect();
		worst.sort_by(|a, b| b.sample.cpu().total_cmp(&a.sample.cpu()));
		let round = |v: f64| (v * 100.0).round() / 100.0;
		let worst: Vec<serde_json::Value> = worst
			.iter()
			.take(WORST)
			.map(|f| {
				let s = &f.sample;
				json!({
					"cpu": round(s.cpu()), "thread": round(s.thread), "input": round(s.input), "tick": round(s.tick),
					"update": round(s.update), "style": round(s.style), "layout": round(s.layout),
					"paint": round(s.paint), "plan": round(s.gfx.plan_ms), "encode": round(s.gfx.encode_ms),
				})
			})
			.collect();
		json!({
			"frames": self.frames.len(),
			"idleFrames": self.idle,
			// Share of refreshes that drew a frame (the rest cost nothing).
			"drawnShare": if drawn + idle > 0.0 { (drawn / (drawn + idle) * 1000.0).round() / 1000.0 } else { 0.0 },
			"seconds": (secs * 1000.0).round() / 1000.0,
			"cpu": of(Sample::cpu),
			"thread": of(|s| s.thread),
			// The app's share (input, tick, update, paint), without the renderer.
			"app": of(Sample::app),
			"input": of(|s| s.input),
			"tick": of(|s| s.tick),
			"update": of(|s| s.update),
			"style": of(|s| s.style),
			"layout": of(|s| s.layout),
			"paint": of(|s| s.paint),
			"plan": of(|s| s.gfx.plan_ms),
			"encode": of(|s| s.gfx.encode_ms),
			"present": of(|s| s.gfx.present_ms),
			"acquire": of(|s| s.gfx.acquire_ms),
			"passes": of(|s| f64::from(s.gfx.passes)),
			"targetsCreated": self.frames.iter().map(|f| f.sample.gfx.created).sum::<u32>(),
			"gpu": Self::stats(self.gpu.clone()),
			"gap": Self::stats(gaps.clone()),
			// Continuous frames that missed at least one refresh.
			"dropped": gaps.iter().filter(|g| **g > REFRESH_MS * 1.5).count(),
			"over8ms": self.frames.iter().filter(|f| f.sample.cpu() > REFRESH_MS).count(),
			"gpuOver8ms": self.gpu.iter().filter(|g| **g > REFRESH_MS).count(),
			"appOver8ms": self.frames.iter().filter(|f| f.sample.app() > REFRESH_MS).count(),
			"threadOver8ms": self.frames.iter().filter(|f| f.sample.thread > REFRESH_MS).count(),
			// The most expensive frames by CPU, per phase.
			"worst": worst,
		})
	}
}

/// Frame-time collector.
#[derive(Debug, Default)]
pub struct Perf {
	/// Frames per stderr report (0: no printing).
	every: usize,
	/// Since the last printed report.
	print: Window,
	/// Since the last `perf reset`.
	all:   Window,
	/// Previous frame's clock (s) and whether it asked for another frame.
	last:  Option<(f64, bool)>,
	/// Frames drawn since launch.
	count: u64,
}

impl Perf {
	/// Reads `STENCIL_PERF` (`1`: report every 120 frames; `N`: every N).
	pub fn from_env() -> Self {
		let every = std::env::var("STENCIL_PERF")
			.ok()
			.map_or(0, |v| match v.trim() {
				"" | "0" => 0,
				"1" => REPORT_EVERY,
				n => n.parse().unwrap_or(REPORT_EVERY),
			});
		Self { every, ..Self::default() }
	}

	/// Whether reports are printed (and GPU timing is on).
	pub const fn printing(&self) -> bool {
		self.every > 0
	}

	/// Frames drawn since launch.
	#[cfg(not(target_arch = "wasm32"))]
	pub const fn frames(&self) -> u64 {
		self.count
	}

	/// Records a drawn frame. `clock` is the window's display-link time (s)
	/// for frame gaps (`None` headless); `more` is whether it asked for the
	/// next frame. `gpu` are GPU times that completed meanwhile.
	pub fn record(&mut self, sample: Sample, gpu: &[f64], clock: Option<f64>, more: bool) {
		self.count += 1;
		let gap = match (self.last, clock) {
			(Some((prev, true)), Some(now)) => Some((now - prev) * 1000.0),
			_ => None,
		};
		self.last = clock.map(|now| (now, more));
		let frame = Frame { sample, gap };
		self.all.push(frame, gpu);
		if self.every == 0 {
			return;
		}
		self.print.push(frame, gpu);
		if self.print.frames.len() >= self.every {
			eprintln!("perf {}", self.print.summary());
			self.print = Window::default();
		}
	}

	/// Counts a refresh the driver did not draw.
	#[cfg(not(target_arch = "wasm32"))]
	pub const fn idle(&mut self) {
		self.all.idle += 1;
		self.print.idle += 1;
	}

	/// The summary since the last [`Perf::reset`].
	#[cfg(not(target_arch = "wasm32"))]
	pub fn summary(&self) -> serde_json::Value {
		self.all.summary()
	}

	/// Starts a new collection.
	#[cfg(not(target_arch = "wasm32"))]
	pub fn reset(&mut self) {
		self.all = Window::default();
		self.last = None;
	}
}
