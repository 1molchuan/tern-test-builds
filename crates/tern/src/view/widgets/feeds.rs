//! Where the widgets' data comes from, and only while a widget shows it:
//! this machine's meters ([`stencil_procs::VitalsMonitor`], every
//! [`EVERY`], paused while the window is out of sight), the providers' usage
//! (`omp usage --json` through [`crate::usage`], every [`STALE`] and on its
//! card's refresh button) and the clock (a timer at each minute's turn). The
//! editor wants all of them for its previews.
//!
//! `widgets fixture` ([`Feeds::fixture`]) stops them and lays out fixed
//! data instead, so scenarios shoot the same pixels every run.

use std::{collections::VecDeque, time::Duration};

use jiff::Timestamp;
use stencil_procs::Vitals;
use stencil_ui::TimerId;

use super::{Tern, draw::SPAN};
use crate::{
	usage::Report,
	widgets::{Builtin, Kind},
};

/// How often the meters sample.
pub(super) const EVERY: Duration = Duration::from_secs(2);
/// How old a usage report may get before it is fetched again.
const STALE: Duration = Duration::from_mins(5);

/// The widgets' data and the samplers behind it.
#[derive(Default)]
pub struct Feeds {
	/// The window's wake, tagged for the widgets.
	wake:       stencil_thread::Wake,
	/// This machine's meters' sampler, once a meter showed.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	monitor:    Option<stencil_procs::VitalsMonitor>,
	/// Whether the sampler was last told to run.
	sampling:   bool,
	/// The meters' last [`SPAN`] samples, oldest first.
	pub vitals: VecDeque<Vitals>,
	/// The usage runner, once a usage widget showed.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fetcher:    Option<crate::usage::Fetcher>,
	/// The last usage report.
	pub usage:  Option<Report>,
	/// Why the last usage run brought no report.
	pub failed: Option<String>,
	/// When the last usage run ended.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	fetched:    Option<web_time::Instant>,
	/// The timer that fetches usage again once it is [`STALE`].
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	due:        Option<TimerId>,
	/// The timer at the next minute's turn, while the clock shows.
	tick:       Option<TimerId>,
	/// Fixed data stands in ([`Self::fixture`]).
	fixture:    bool,
	/// The window was out of sight at the last [`tick`].
	hidden:     bool,
}

/// What the widgets shown need fed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Needs {
	/// This machine's meters.
	vitals: bool,
	/// The providers' usage.
	usage:  bool,
	/// The time.
	clock:  bool,
}

impl Feeds {
	/// Hands the samplers the window's wake.
	pub fn set_wake(&mut self, wake: stencil_thread::Wake) {
		self.wake = wake;
	}

	/// The window's wake, tagged for the widgets: a card's background job
	/// wakes the window with it to have the card read again
	/// ([`super::poll`]).
	pub const fn wake(&self) -> &stencil_thread::Wake {
		&self.wake
	}

	/// Whether fixed data stands in ([`Self::fixture`]): cards show fixed
	/// data too, sampling nothing.
	pub const fn fixed(&self) -> bool {
		self.fixture
	}

	/// The newest meters' sample.
	pub fn latest(&self) -> Option<&Vitals> {
		self.vitals.back()
	}

	/// Whether a usage run is under way.
	pub fn fetching(&self) -> bool {
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		return self
			.fetcher
			.as_ref()
			.is_some_and(crate::usage::Fetcher::busy);
		#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
		false
	}

	/// Lays out fixed meters, usage and history for scenarios (the clock is
	/// the harness's pinned one), stopping the samplers.
	pub fn fixture(&mut self, now: Timestamp) {
		const GB: u64 = 1 << 30;
		// Traffic in bursts and lulls, ending at 742 KB/s down and 138 KB/s
		// up: a base and three waves (amplitude, frequency, phase), in kB/s.
		const RX: (f64, [(f64, f64, f64); 3]) =
			(520.0, [(330.0, 8.0, 5.6), (210.0, 19.0, 3.6), (90.0, 41.0, 4.0)]);
		const TX: (f64, [(f64, f64, f64); 3]) =
			(150.0, [(95.0, 6.0, 3.3), (60.0, 23.0, 2.2), (25.0, 47.0, 1.8)]);
		#[expect(
			clippy::cast_possible_truncation,
			clippy::cast_sign_loss,
			reason = "a fixture's curve, kept positive"
		)]
		let traffic = |u: f64, (base, waves): (f64, [(f64, f64, f64); 3])| {
			let k = waves
				.iter()
				.fold(base, |s, &(a, f, p)| a.mul_add(u.mul_add(f, p).sin(), s));
			(k.max(1.0) * 1000.0) as u64
		};
		self.fixture = true;
		self.sampling = false;
		#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
		{
			self.monitor = None;
			self.fetcher = None;
		}
		self.vitals = (0..SPAN as u64)
			.map(|i| {
				#[expect(clippy::cast_precision_loss, reason = "a fixture's curve")]
				let t = i as f32 / SPAN as f32;
				// The load climbs with a wobble to its last sample's 3.21.
				#[expect(clippy::cast_precision_loss, reason = "a fixture's curve")]
				let u = i as f64 / (SPAN - 1) as f64;
				let wobble = 0.3 * (u * std::f64::consts::PI * 3.0).sin();
				Vitals {
					seq:          i + 1,
					cpu:          18.0 + 30.0 * (t * 9.0).sin().abs() * t,
					cores:        12,
					memory_used:  21 * GB + i * GB / 8,
					memory_total: 36 * GB,
					memory_parts: Some(stencil_procs::MemoryParts {
						app:        15 * GB + i * GB / 8 + GB / 3,
						wired:      3 * GB + GB / 2,
						compressed: 2 * GB + GB / 6,
						cached:     6 * GB + GB / 5,
					}),
					pressure:     Some(stencil_procs::Pressure::Normal),
					swap_used:    GB + GB / 5,
					swap_total:   2 * GB,
					gpu:          Some(8.0 + 24.0 * (t * 5.0).cos().abs()),
					gpu_memory:   Some(3 * GB + i * GB / 64),
					gpu_cores:    Some(18),
					disk_used:    612 * GB,
					disk_total:   994 * GB,
					net_rx:       traffic(u, RX),
					net_tx:       traffic(u, TX),
					load:         Some([2.4 + 0.81 * u + wobble, 2.70 + 0.17 * u + wobble / 6.0, 2.40]),
					tasks:        Some(stencil_procs::Tasks {
						processes: Some(684),
						threads:   3_412,
						running:   None,
					}),
				}
			})
			.collect();
		self.usage = Some(crate::usage::fixture(now));
		self.failed = None;
	}
}

/// What the bar (and the editor, for its previews) needs fed now.
fn needs(app: &Tern) -> Needs {
	if !super::has_bar(app) {
		return Needs::default();
	}
	if super::editing(app) {
		return Needs { vitals: true, usage: true, clock: true };
	}
	let mut needs = Needs::default();
	for w in &app.session.settings.widgets {
		match w.kind() {
			Some(Kind::Builtin(Builtin::Clock)) => needs.clock = true,
			Some(Kind::Builtin(b)) if b.metered() => needs.vitals = true,
			Some(Kind::Usage(_)) => needs.usage = true,
			_ => {},
		}
	}
	needs
}

/// Runs the samplers the widgets shown need, and only those: the meters
/// while the window is in sight, usage once its report is [`STALE`], the
/// clock's timer.
pub fn sync(app: &mut Tern) {
	let needs = needs(app);
	let fixture = app.widgets.feeds.fixture;
	sample(app, needs.vitals && !fixture && !app.ui.occluded());
	if needs.usage && !fixture {
		fetch(app, false);
	}
	if needs.clock && app.widgets.feeds.tick.is_none() {
		let ms = stencil_ui::clock::now().as_millisecond().rem_euclid(60_000);
		#[expect(clippy::cast_precision_loss, reason = "ms within a minute")]
		let left = (60_000 - ms) as f64 + 20.0;
		app.widgets.feeds.tick = Some(app.ui.after(left, |app: &mut Tern| {
			app.widgets.feeds.tick = None;
			super::sync(app);
		}));
	} else if !needs.clock
		&& let Some(timer) = app.widgets.feeds.tick.take()
	{
		app.ui.cancel_timer(timer);
	}
}

/// Every frame: once the window came into sight or went out of it, the
/// meters follow.
pub fn tick(app: &mut Tern) {
	let hidden = app.ui.occluded();
	if hidden != app.widgets.feeds.hidden {
		app.widgets.feeds.hidden = hidden;
		sync(app);
	}
}

/// Starts or pauses this machine's meters' sampler.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn sample(app: &mut Tern, on: bool) {
	let feeds = &mut app.widgets.feeds;
	if feeds.sampling == on {
		return;
	}
	feeds.sampling = on;
	match &feeds.monitor {
		Some(monitor) => {
			monitor.set_paused(!on);
			if on {
				monitor.refresh();
			}
		},
		None if on => {
			feeds.monitor = Some(stencil_procs::VitalsMonitor::start(EVERY, feeds.wake.clone()));
		},
		None => {},
	}
}

/// This platform samples no meters.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
fn sample(app: &mut Tern, on: bool) {
	let _ = (app, on, EVERY);
}

/// Fetches the providers' usage when its report is missing or [`STALE`]
/// (`fresh`: at once, dropping omp's cached reports), then again once it
/// goes stale. A headless session never runs omp: its shots and tests
/// would depend on the accounts of the machine they run on.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn fetch(app: &mut Tern, fresh: bool) {
	let ephemeral = app.session.ephemeral();
	let feeds = &mut app.widgets.feeds;
	if feeds.fixture {
		return;
	}
	if ephemeral {
		feeds
			.failed
			.get_or_insert_with(|| String::from("headless sessions don't run omp"));
		return;
	}
	let wake = feeds.wake.clone();
	let fetcher = feeds
		.fetcher
		.get_or_insert_with(|| crate::usage::Fetcher::new(wake));
	if fetcher.busy() {
		return;
	}
	let age = feeds.fetched.map(|at| at.elapsed());
	if !fresh && age.is_some_and(|age| age < STALE) {
		if feeds.due.is_none() {
			let left = STALE.saturating_sub(age.unwrap_or_default());
			let ms = left.as_secs_f64() * 1000.0 + 50.0;
			feeds.due = Some(app.ui.after(ms, |app: &mut Tern| {
				app.widgets.feeds.due = None;
				sync(app);
			}));
		}
		return;
	}
	if let Some(timer) = feeds.due.take() {
		app.ui.cancel_timer(timer);
	}
	fetcher.fetch(fresh);
}

/// This platform runs no omp.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
pub fn fetch(app: &mut Tern, fresh: bool) {
	let _ = (app, fresh, STALE);
}

/// Takes what the samplers brought since the last poll; whether anything
/// did.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub fn poll(app: &mut Tern) -> bool {
	let feeds = &mut app.widgets.feeds;
	let sample = feeds
		.monitor
		.as_ref()
		.and_then(stencil_procs::VitalsMonitor::latest)
		.filter(|sample| feeds.vitals.back().is_none_or(|last| sample.seq > last.seq));
	let mut news = sample.is_some();
	if let Some(sample) = sample {
		if feeds.vitals.len() == SPAN {
			feeds.vitals.pop_front();
		}
		feeds.vitals.push_back(sample);
	}
	if let Some(outcome) = feeds.fetcher.as_mut().and_then(crate::usage::Fetcher::take) {
		feeds.fetched = Some(web_time::Instant::now());
		match outcome {
			Ok(report) => {
				feeds.usage = Some(report);
				feeds.failed = None;
			},
			Err(why) => feeds.failed = Some(why),
		}
		news = true;
	}
	news
}

/// Nothing samples here.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
pub const fn poll(_: &mut Tern) -> bool {
	false
}
