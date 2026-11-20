//! Where the widgets' data comes from, and only while a widget shows it:
//! the meters of the focused pane's host (every [`EVERY`], paused while the
//! window is out of sight), the providers' usage (`omp usage --json`
//! through [`crate::usage`], every [`STALE`] and on its card's refresh
//! button) and the clock (a timer at each minute's turn). The editor wants
//! all of them for its previews.
//!
//! The meters follow focus across hosts ([`Feeds::host`]): this machine's
//! come from a [`stencil_procs::VitalsMonitor`], a remote host's from a
//! session with its daemon ([`VitalsSession`]), and their history starts
//! over at each change of host. A host too old to report them, or out of
//! reach before its first sample, leaves them empty. Cards that list the
//! host's processes sample them the same way ([`ProcFeed`]). Usage and the
//! clock stay this machine's.
//!
//! `widgets fixture` ([`Feeds::fixture`]) stops them and lays out fixed
//! data instead, so scenarios shoot the same pixels every run.

use std::{collections::VecDeque, time::Duration};

use jiff::Timestamp;
use stencil_procs::Vitals;
use stencil_ui::TimerId;

use super::{Tern, draw::SPAN};
use crate::{
	daemon::client::VitalsSession,
	session::hosts::{self, HostId},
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
	/// The host whose meters show: the focused pane's ([`follow`]).
	host:       HostId,
	/// This machine's meters' sampler, once one of its meters showed.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	monitor:    Option<stencil_procs::VitalsMonitor>,
	/// Whether this machine's sampler was last told to run.
	sampling:   bool,
	/// A remote host's meters' session, while they show that host.
	remote:     Option<VitalsSession>,
	/// The sample [`Self::vitals`] starts after: the one this machine's
	/// sampler already held when the meters came back to it.
	after:      u64,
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
	/// The meters.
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

	/// The host whose meters show: the focused pane's.
	pub const fn host(&self) -> HostId {
		self.host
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
		self.remote = None;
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
	// Put away, the bar shows nothing to feed.
	if app.session.settings.widgets_hidden {
		return Needs::default();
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

/// The remote host whose meters show, by name: `None` for this machine and
/// under fixed data. Cards name it in place of this machine's facts.
pub fn remote(app: &Tern) -> Option<&str> {
	let feeds = &app.widgets.feeds;
	if feeds.fixture || hosts::on_this_machine(feeds.host) {
		return None;
	}
	app.session.host(feeds.host).map(|h| h.name.as_str())
}

/// Runs the samplers the widgets shown need, and only those: the meters
/// (of the focused pane's host) while the window is in sight, usage once
/// its report is [`STALE`], the clock's timer.
pub fn sync(app: &mut Tern) {
	let needs = needs(app);
	let fixture = app.widgets.feeds.fixture;
	if !fixture {
		follow(app);
	}
	sample(app, needs.vitals && !fixture && !app.ui.occluded());
	if needs.usage && !fixture {
		fetch(app, false);
	}
	if needs.clock && app.widgets.feeds.tick.is_none() {
		let ms = stencil_time::clock::now()
			.as_millisecond()
			.rem_euclid(60_000);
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

/// Occlusion changes cause app frames so the meters can follow.
pub fn tick(app: &mut Tern) {
	let hidden = app.ui.occluded();
	if hidden != app.widgets.feeds.hidden {
		app.widgets.feeds.hidden = hidden;
		sync(app);
	}
}

/// Points the meters at the focused pane's host (the current space's
/// without one), starting their history over when that is another host.
fn follow(app: &mut Tern) {
	let session = &app.session;
	let host = session
		.focus_id()
		.map_or_else(|| session.current_host(), hosts::host_of);
	let feeds = &mut app.widgets.feeds;
	if host == feeds.host {
		return;
	}
	tracing::debug!(from = feeds.host, to = host, "meters follow the focused host");
	feeds.host = host;
	feeds.remote = None;
	feeds.vitals.clear();
	// This machine's sampler still holds the sample from before it paused.
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	let held = feeds
		.monitor
		.as_ref()
		.and_then(stencil_procs::VitalsMonitor::latest)
		.map_or(0, |v| v.seq);
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	let held = 0;
	feeds.after = if hosts::on_this_machine(host) {
		held
	} else {
		0
	};
}

/// Runs (`on`) or pauses the sampler of the host the meters show; this
/// machine's pauses while they show another.
fn sample(app: &mut Tern, on: bool) {
	let host = app.widgets.feeds.host;
	let here = hosts::on_this_machine(host);
	sample_here(&mut app.widgets.feeds, on && here);
	if !here {
		sample_remote(app, host, on);
	}
}

/// Starts or pauses this machine's meters' sampler.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn sample_here(feeds: &mut Feeds, on: bool) {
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

/// This platform samples no meters of its own.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
const fn sample_here(_: &mut Feeds, _: bool) {}

/// Runs (`on`) or pauses remote host `host`'s meters' session, opening it
/// (or carrying it over to a new connection) while the host's daemon
/// reports them.
fn sample_remote(app: &mut Tern, host: HostId, on: bool) {
	let Tern { session, widgets, .. } = app;
	let feeds = &mut widgets.feeds;
	match session.screen_client(host) {
		Some(client) if client.runs_vitals() => match &mut feeds.remote {
			Some(remote) => remote.reattach(client),
			None if on => {
				tracing::debug!(host, "meters session opening");
				feeds.remote = Some(client.vitals_session());
			},
			None => {},
		},
		// A daemon too old to report its meters.
		Some(_) => feeds.remote = None,
		// Out of reach: the session keeps its last sample until the link is
		// back.
		None => {},
	}
	if let Some(remote) = &feeds.remote {
		remote.run(on, EVERY);
	}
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

/// A card's process sampler on the host the meters show ([`Feeds::host`]):
/// this machine's [`stencil_procs::Monitor`], else a session with the
/// host's daemon. Cards run one only while they show, and start another
/// once the meters move to another host ([`ProcFeed::follows`]).
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
pub struct ProcFeed {
	/// The host it samples.
	host:   HostId,
	/// Where its samples come from.
	source: ProcSource,
	/// Its interval.
	every:  Duration,
	/// Paused.
	paused: bool,
}

/// Where a [`ProcFeed`]'s samples come from.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
enum ProcSource {
	/// This machine's sampler thread.
	Here(stencil_procs::Monitor),
	/// A remote host's daemon.
	Daemon(crate::daemon::client::ProcsSession),
}

#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
impl ProcFeed {
	/// Samples the processes of the host `app`'s meters show every `every`,
	/// at once first; `None` where they can't be read: this machine can't
	/// list its processes, or the host is out of reach or too old to.
	pub fn start(app: &Tern, every: Duration) -> Option<Self> {
		let feeds = &app.widgets.feeds;
		let host = feeds.host;
		let source = if hosts::on_this_machine(host) {
			if !stencil_procs::SUPPORTED {
				return None;
			}
			ProcSource::Here(stencil_procs::Monitor::start(every, feeds.wake.clone()))
		} else {
			let client = app.session.screen_client(host).filter(|c| c.runs_procs())?;
			let session = client.procs_session();
			session.run(true, every);
			ProcSource::Daemon(session)
		};
		Some(Self { host, source, every, paused: false })
	}

	/// Whether it samples the host `app`'s meters show.
	pub const fn follows(&self, app: &Tern) -> bool {
		self.host == app.widgets.feeds.host
	}

	/// Whether it samples this machine, whose processes include Tern's own.
	pub const fn here(&self) -> bool {
		matches!(self.source, ProcSource::Here(_))
	}

	/// The newest sample (numbered from 1: the first measures no process's
	/// share yet).
	pub fn latest(&self) -> Option<std::sync::Arc<stencil_procs::Snapshot>> {
		match &self.source {
			ProcSource::Here(monitor) => monitor.latest(),
			ProcSource::Daemon(session) => session.latest(),
		}
	}

	/// Samples every `every` from now on.
	pub fn set_interval(&mut self, every: Duration) {
		self.every = every;
		self.apply();
	}

	/// Pauses or resumes sampling; while paused the newest sample stays.
	pub fn set_paused(&mut self, paused: bool) {
		self.paused = paused;
		self.apply();
	}

	/// Tells the sampler its interval and whether it runs.
	fn apply(&self) {
		match &self.source {
			ProcSource::Here(monitor) => {
				monitor.set_interval(self.every);
				monitor.set_paused(self.paused);
			},
			ProcSource::Daemon(session) => session.run(!self.paused, self.every),
		}
	}
}

/// Takes what the samplers brought since the last poll; whether anything
/// did.
pub fn poll(app: &mut Tern) -> bool {
	let feeds = &mut app.widgets.feeds;
	let after = feeds.vitals.back().map_or(feeds.after, |last| last.seq);
	let sample = latest(feeds).filter(|sample| sample.seq > after);
	let news = sample.is_some();
	if let Some(sample) = sample {
		crate::record::vitals(feeds.host, &sample);
		if feeds.vitals.len() == SPAN {
			feeds.vitals.pop_front();
		}
		feeds.vitals.push_back(sample);
	}
	news | poll_usage(feeds)
}

/// The newest sample of the host the meters show.
fn latest(feeds: &Feeds) -> Option<Vitals> {
	if !hosts::on_this_machine(feeds.host) {
		return feeds.remote.as_ref().and_then(VitalsSession::latest);
	}
	#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
	return feeds
		.monitor
		.as_ref()
		.and_then(stencil_procs::VitalsMonitor::latest);
	#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
	None
}

/// Takes the usage run's outcome, if it ended; whether one did.
#[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
fn poll_usage(feeds: &mut Feeds) -> bool {
	let Some(outcome) = feeds.fetcher.as_mut().and_then(crate::usage::Fetcher::take) else {
		return false;
	};
	feeds.fetched = Some(web_time::Instant::now());
	crate::record::usage(&outcome);
	match outcome {
		Ok(report) => {
			feeds.usage = Some(report);
			feeds.failed = None;
		},
		Err(why) => feeds.failed = Some(why),
	}
	true
}

/// This platform runs no omp.
#[cfg(any(target_arch = "wasm32", target_os = "ios", target_os = "android"))]
const fn poll_usage(_: &mut Feeds) -> bool {
	false
}
