//! Where the widgets' data comes from, and only while a widget shows it:
//! this machine's meters ([`stencil_procs::VitalsMonitor`], every
//! [`EVERY`], paused while the window is out of sight), the providers' usage
//! (`omp usage --json` through [`crate::usage`], every [`STALE`] and on the
//! refresh button) and the clock (a timer at each minute's turn). The editor
//! wants all of them for its previews.
//!
//! `widgets fixture` ([`Feeds::fixture`]) stops them and lays out fixed
//! data instead, so scenarios shoot the same pixels every run.

use std::{collections::VecDeque, time::Duration};

use jiff::{SignedDuration, Timestamp};
use stencil_procs::Vitals;
use stencil_ui::TimerId;

use super::{Tern, draw::SPAN};
use crate::{
	usage::{Provider, Report, Window},
	widgets::{Builtin, Kind},
};

/// How often the meters sample.
const EVERY: Duration = Duration::from_secs(2);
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
				Vitals {
					seq:          i + 1,
					cpu:          18.0 + 30.0 * (t * 9.0).sin().abs() * t,
					cores:        12,
					memory_used:  21 * GB + i * GB / 8,
					memory_total: 36 * GB,
					gpu:          Some(8.0 + 24.0 * (t * 5.0).cos().abs()),
					disk_used:    612 * GB,
					disk_total:   994 * GB,
					net_rx:       40_000 + (i % 7) * 180_000,
					net_tx:       12_000 + (i % 5) * 9_000,
					load:         Some([3.21, 2.87, 2.40]),
				}
			})
			.collect();
		let at = |m: i64| now.checked_add(SignedDuration::from_mins(m)).ok();
		let window = |label: &str, hours: u64, used: f32, resets: i64| Window {
			label: label.to_owned(),
			duration: Some(Duration::from_hours(hours)),
			meter: None,
			used,
			resets: at(resets),
			accounts: 1,
		};
		self.usage = Some(Report {
			providers: vec![
				Provider {
					id:      String::from("anthropic"),
					name:    String::from("Claude"),
					windows: vec![window("5h", 5, 0.07, 28), window("7d", 168, 0.33, 4 * 1440 + 180)],
				},
				Provider {
					id:      String::from("openai-codex"),
					name:    String::from("Codex"),
					windows: vec![window("7d", 168, 0.81, 2 * 1440 + 300)],
				},
				Provider {
					id:      String::from("github-copilot"),
					name:    String::from("Copilot"),
					windows: vec![Window {
						label:    String::from("Monthly"),
						duration: None,
						meter:    None,
						used:     0.12,
						resets:   at(19 * 1440),
						accounts: 1,
					}],
				},
			],
		});
		self.failed = None;
	}
}

/// What the bar (and the editor, for its previews) needs fed now.
fn needs(app: &Tern) -> Needs {
	if super::super::phone::on(app) {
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
	let mut news = false;
	if let Some(sample) = feeds
		.monitor
		.as_ref()
		.and_then(stencil_procs::VitalsMonitor::latest)
		&& feeds.vitals.back().is_none_or(|last| sample.seq > last.seq)
	{
		if feeds.vitals.len() == SPAN {
			feeds.vitals.pop_front();
		}
		feeds.vitals.push_back(sample);
		news = true;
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
