//! The CPU widget's card: how busy this machine's processor is and who keeps
//! it busy, which the widget's one figure can't say.
//!
//! - The head names the chip (`Apple M3 Pro`); the hero is the use now with the
//!   load average beside it, over the last [`SPAN`] samples as a graph the
//!   card's width (a dashed line at their average), its peak and average under
//!   it.
//! - Cores: one column per logical core, filled as it is busy, the chip's
//!   performance and efficiency cores counted (macOS) or its physical ones.
//! - Top processes: the [`TOP`] busiest, with their app icons, what they run
//!   (the first argument that isn't a flag: `build`, `vite.js`) and their share
//!   of one core, as process monitors print it.
//! - The foot: the machine's uptime and a button opening a task-manager block
//!   (the full table, to quit what runs away).
//!
//! The use and its history are the bar's meters' ([`super::super::feeds`]);
//! cores, processes and uptime come from a process sampler
//! on the meters' host ([`super::super::feeds::ProcFeed`]) the card runs only
//! while it shows, first a second apart (a process's share needs two
//! samples), then every two seconds. For a remote host everything comes from
//! it and the head names the host instead of this machine's chip. Under
//! `widgets fixture` it samples nothing and shows fixed data.
//!
//! DOM (`.wgc[data-widget=cpu]`): `.wgc-head` (`.wgc-cpu-chip`), `.wgc-hero`,
//! `.wgc-cpu-chart` (`svg.wgc-spark`, `.wgc-cpu-axis`),
//! `.wgc-sec.wgc-cpu-cores` (`.wgc-cpu-bars > .wgc-cpu-core > .wgc-cpu-cf`),
//! `.wgc-sec.wgc-cpu-top` (`.wgc-row.wgc-cpu-pr` rows), `.wgc-foot`
//! (`.wgc-hint.wgc-cpu-up`, `button.wgc-btn`). Styles: `styles/cards/cpu.css`.

use std::sync::LazyLock;
#[cfg(desktop)]
use std::time::Duration;

use stencil_i18n::tr;
use stencil_math::{DSize, DVec2};
use stencil_procs::{Proc, Snapshot};
use stencil_tern_icons::Icon;
use stencil_ui::{
	Event, EventKind, NodeId, Ui,
	css::{Length, Property},
	ui,
};

#[cfg(desktop)]
use super::super::feeds::ProcFeed;
use super::{
	super::{
		draw::{Face, Glyph, SPAN},
		face::{self, Cx},
	},
	Card, Tern, glyph_into,
};
use crate::{
	program::Program,
	view::procs::units,
	widgets::{Builtin, Style},
};

/// How many of the busiest processes the card lists.
const TOP: usize = 5;
/// Seconds between the meters' samples (the feeds' interval): what the
/// graph's [`SPAN`] covers.
const STEP_SECS: usize = 2;
/// The graph's box (px): the card's width inside its padding, and its
/// height.
const CHART: DSize = DSize::new(272.0, 44.0);
/// A core's share (0–100) past which its column warns, and past which it
/// alarms (the meter's levels).
const LEVELS: (u8, u8) = (80, 95);

/// The CPU widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(CpuCard {
		shown:                   Shown::default(),
		#[cfg(desktop)]
		sampler:                 None,
		parts:                   None,
	})
}

/// The card: what it shows, the sampler behind its processes, and its
/// elements.
struct CpuCard {
	/// What the card shows.
	shown:   Shown,
	/// The process sampler, while the card shows live data.
	#[cfg(desktop)]
	sampler: Option<Sampler>,
	/// Its elements, once painted.
	parts:   Option<Parts>,
}

/// The process sampler the card runs.
#[cfg(desktop)]
struct Sampler {
	/// The sampler, on the meters' host.
	feed:   ProcFeed,
	/// It was told its steady interval (after the first useful sample).
	steady: bool,
	/// It was told to pause (the window out of sight).
	paused: bool,
	/// The snapshot last read.
	seen:   u64,
}

/// What the card shows, compared with what it painted.
#[derive(Clone, Debug, Default, PartialEq)]
struct Shown {
	/// Use now (0–1), `None` before the first sample.
	now:    Option<f32>,
	/// `data-level` of the use now.
	level:  Option<&'static str>,
	/// Recent use (0–1, oldest first).
	series: Vec<f32>,
	/// The 1, 5 and 15-minute load averages.
	load:   Option<[f64; 3]>,
	/// Logical cores.
	cores:  usize,
	/// The processor.
	chip:   Chip,
	/// What the process sampler took.
	procs:  Procs,
}

/// What the process sampler took.
#[derive(Clone, Debug, Default, PartialEq)]
enum Procs {
	/// This platform can't sample processes.
	Unsupported,
	/// No useful sample yet.
	#[default]
	Reading,
	/// A sample's figures.
	Sampled(Sample),
}

/// A process sample's figures, as the card prints them.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sample {
	/// Each logical core's use (0–100).
	cores:  Vec<u8>,
	/// The busiest processes, busiest first.
	top:    Vec<Top>,
	/// The machine's uptime (`3d 4h`); empty when unknown.
	uptime: String,
}

/// One of the busiest processes.
#[derive(Clone, Debug, PartialEq)]
struct Top {
	/// Its app icon.
	icon:  Icon,
	/// Its name.
	name:  String,
	/// What it runs: its first argument that isn't a flag, a path down to
	/// its file name; may be empty.
	what:  String,
	/// Its share of one core (`182.4`).
	share: String,
}

/// The processor: its name and how its cores divide.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Chip {
	/// Its name (`Apple M3 Pro`); empty when unknown.
	brand: String,
	/// How its cores divide (`6 performance · 6 efficiency`, `8 physical`);
	/// empty when it tells nothing more than their count.
	kinds: String,
}

/// The card's elements.
struct Parts {
	/// The chip's name, in the head.
	chip:   NodeId,
	/// The hero's figure and unit, and its caption: the load averages
	/// after their label, or what it waits for.
	num:    NodeId,
	unit:   NodeId,
	cap:    NodeId,
	ll:     NodeId,
	load:   NodeId,
	/// The graph: its box (`data-level`), area, line and average line.
	chart:  NodeId,
	area:   NodeId,
	line:   NodeId,
	avg:    NodeId,
	/// The graph's caption (its average and peak) and their figures.
	stats:  NodeId,
	mean:   NodeId,
	peak:   NodeId,
	/// The cores' heading (count, kinds) and their columns' row.
	count:  NodeId,
	kinds:  NodeId,
	bars:   NodeId,
	/// Each core's column fill.
	fills:  Vec<NodeId>,
	/// The processes' section, its rows' list and what it says without
	/// them.
	top:    NodeId,
	list:   NodeId,
	note:   NodeId,
	/// The rows mounted, in order.
	rows:   Vec<Row>,
	/// The foot's uptime.
	uptime: NodeId,
}

/// One process row's elements and the icon it shows.
struct Row {
	root: NodeId,
	ico:  NodeId,
	icon: Option<Icon>,
	name: NodeId,
	what: NodeId,
	val:  NodeId,
}

impl Card for CpuCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let feeds = &cx.app.widgets.feeds;
		let fixed = feeds.fixed();
		let latest = feeds.latest();
		let (now, level, series) = match face::builtin(cx, Builtin::Cpu, Style::Graph) {
			Face::Meter(m, _) => (m.value, m.level, m.series),
			_ => (None, None, Vec::new()),
		};
		let procs = if fixed {
			#[cfg(desktop)]
			retire(self.sampler.take());
			Procs::Sampled(fixture(latest.map_or(0, |v| v.cores), now.unwrap_or(0.0)))
		} else {
			self.sample(cx.app)
		};
		let shown = Shown {
			now,
			level,
			series,
			load: latest.and_then(|v| v.load),
			cores: latest.map_or(0, |v| v.cores),
			chip: if fixed {
				Chip {
					brand: tr!("widgets.cards_cpu.apple_m3_pro").into_owned(),
					kinds: tr!("widgets.cards_cpu.label_6_performance_6_efficiency").into_owned(),
				}
			} else if let Some(host) = super::super::feeds::remote(cx.app) {
				Chip { brand: host.to_owned(), kinds: String::new() }
			} else {
				CHIP.clone()
			},
			procs,
		};
		let changed = shown != self.shown || self.parts.is_none();
		self.shown = shown;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let parts = self.parts.get_or_insert_with(|| mount(ui, body));
		draw(ui, parts, &self.shown);
	}
}

impl CpuCard {
	/// Takes the process sampler's newest sample on the meters' host,
	/// starting it first (again when the host changed); it pauses while the
	/// window is out of sight.
	#[cfg(desktop)]
	fn sample(&mut self, app: &Tern) -> Procs {
		let hidden = app.ui.occluded();
		if self.sampler.as_ref().is_some_and(|s| !s.feed.follows(app)) {
			retire(self.sampler.take());
			self.shown.procs = Procs::Reading;
		}
		if self.sampler.is_none() {
			let Some(feed) = ProcFeed::start(app, Duration::from_secs(1)) else {
				return Procs::Unsupported;
			};
			self.sampler = Some(Sampler { feed, steady: false, paused: false, seen: 0 });
		}
		let Some(sampler) = self.sampler.as_mut() else {
			return Procs::Unsupported;
		};
		if sampler.paused != hidden {
			sampler.paused = hidden;
			sampler.feed.set_paused(hidden);
		}
		let Some(snap) = sampler.feed.latest() else {
			return self.shown.procs.clone();
		};
		// The first sample measures no process yet.
		if snap.seq < 2 {
			return Procs::Reading;
		}
		if !sampler.steady {
			sampler
				.feed
				.set_interval(Duration::from_secs(STEP_SECS as u64));
			sampler.steady = true;
		}
		if snap.seq == sampler.seen {
			return self.shown.procs.clone();
		}
		sampler.seen = snap.seq;
		Procs::Sampled(sampled(&snap))
	}

	/// This platform samples no processes.
	#[cfg(not(desktop))]
	fn sample(&mut self, _app: &Tern) -> Procs {
		Procs::Unsupported
	}
}

/// Stops the card's sampler off the window's thread: stopping waits for a
/// sample under way, which takes a while on a busy machine.
#[cfg(desktop)]
fn retire(sampler: Option<Sampler>) {
	if let Some(sampler) = sampler {
		stencil_thread::pool(stencil_thread::Qos::Utility).spawn(move || drop(sampler));
	}
}

#[cfg(desktop)]
impl Drop for CpuCard {
	fn drop(&mut self) {
		retire(self.sampler.take());
	}
}

/// What snapshot `snap` tells: the cores' use, the busiest processes and
/// the uptime.
fn sampled(snap: &Snapshot) -> Sample {
	let mut busy: Vec<&Proc> = snap.procs.iter().filter(|p| p.cpu > 0.0).collect();
	let by_share = |a: &&Proc, b: &&Proc| b.cpu.total_cmp(&a.cpu).then(a.pid.cmp(&b.pid));
	if busy.len() > TOP {
		busy.select_nth_unstable_by(TOP - 1, by_share);
		busy.truncate(TOP);
	}
	busy.sort_unstable_by(by_share);
	Sample {
		cores:  snap.totals.cores.iter().map(|&c| whole(c)).collect(),
		top:    busy
			.into_iter()
			.map(|p| Top {
				icon:  Program::of_process(&p.name, &p.cmd).icon(),
				name:  p.name.clone(),
				what:  what(&p.cmd),
				share: units::share(p.cpu),
			})
			.collect(),
		uptime: uptime(snap.totals.uptime),
	}
}

/// What a command line runs: its first argument past the program that
/// isn't a flag or a bare number, a path down to its file name (`build`,
/// `vite.js`); empty without one.
fn what(cmd: &[String]) -> String {
	cmd.iter()
		.skip(1)
		.find(|a| !a.starts_with('-') && a.chars().any(char::is_alphabetic))
		.map_or_default(|a| a.trim_end_matches('/').rsplit('/').next().unwrap_or(a))
		.to_owned()
}

/// `secs` of uptime, its two largest units (`3d 4h`, `5h 12m`, `12m`);
/// empty when unknown (0).
fn uptime(secs: u64) -> String {
	let (d, h, m) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60);
	match (d, h) {
		_ if secs == 0 => String::new(),
		(0, 0) => tr!("widgets.cards_cpu.m", m = stencil_i18n::Arg::display(&m)),
		(0, _) => tr!(
			"widgets.cards_cpu.h_m",
			h = stencil_i18n::Arg::display(&h),
			m = stencil_i18n::Arg::display(&m),
		),
		_ => tr!(
			"widgets.cards_cpu.d_h",
			d = stencil_i18n::Arg::display(&d),
			h = stencil_i18n::Arg::display(&h),
		),
	}
}

/// A share in percent, rounded to a whole one (0–100).
const fn whole(percent: f32) -> u8 {
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0–100")]
	let p = percent.clamp(0.0, 100.0).round() as u8;
	p
}

/// The fixed sample `widgets fixture` shows: `cores` columns around the
/// use now (`now`, 0–1), the performance cores busier, and a build at work.
fn fixture(cores: usize, now: f32) -> Sample {
	const WEIGHTS: [f32; 12] = [1.9, 1.6, 1.75, 1.3, 1.45, 1.1, 0.45, 0.3, 0.5, 0.25, 0.35, 0.2];
	let top = |icon: &str, name: &str, what: &str, share: f32| Top {
		icon:  Program::of_process(icon, &[]).icon(),
		name:  name.to_owned(),
		what:  what.to_owned(),
		share: units::share(share),
	};
	Sample {
		cores:  (0..cores)
			.map(|i| whole(now * 100.0 * WEIGHTS[i % WEIGHTS.len()]))
			.collect(),
		top:    vec![
			top("cargo", "cargo", "build", 284.6),
			top("rustc", "rustc", "stencil_tern", 96.2),
			top("claude", "node", "claude", 31.4),
			top("tern", "tern", "", 12.8),
			top("WindowServer", "WindowServer", "", 7.9),
		],
		uptime: uptime(3 * 86_400 + 4 * 3600 + 17 * 60),
	}
}

/// This machine's processor, read once.
static CHIP: LazyLock<Chip> = LazyLock::new(read_chip);

/// Reads the processor's name and how its cores divide.
#[cfg(desktop)]
fn read_chip() -> Chip {
	use std::fmt::Write as _;

	use sysinfo::{CpuRefreshKind, RefreshKind, System};

	let sys = System::new_with_specifics(RefreshKind::nothing().with_cpu(CpuRefreshKind::nothing()));
	let (brand, logical) = sys.as_ref().map_or_else(
		|_| (String::new(), 0),
		|s| {
			let brand = s.cpus().first().map(|c| c.brand().trim().to_owned());
			(brand.unwrap_or_default(), s.cpus().len())
		},
	);
	let mut kinds = String::new();
	#[cfg(target_os = "macos")]
	for (level, count) in perf_levels() {
		if !kinds.is_empty() {
			kinds.push_str(" · ");
		}
		let _ = write!(kinds, "{count} {}", level.to_lowercase());
	}
	if kinds.is_empty()
		&& let Ok(physical) = System::physical_core_count()
		&& physical != logical
	{
		let _ = write!(kinds, "{physical} physical");
	}
	Chip { brand, kinds }
}

/// Nothing to read here.
#[cfg(not(desktop))]
fn read_chip() -> Chip {
	Chip::default()
}

/// The chip's core kinds and their logical counts (`Performance`, 6),
/// from `hw.perflevelN`; empty on a processor of one kind.
#[cfg(target_os = "macos")]
fn perf_levels() -> Vec<(String, u32)> {
	let levels = sysctl_u32("hw.nperflevels").unwrap_or(0);
	if levels < 2 {
		return Vec::new();
	}
	(0..levels)
		.filter_map(|i| {
			let name = sysctl_string(&tr!(
				"widgets.cards_cpu.hw_perflevel_name",
				i = stencil_i18n::Arg::display(&i),
			))?;
			let count = sysctl_u32(&tr!(
				"widgets.cards_cpu.hw_perflevel_logicalcpu",
				i = stencil_i18n::Arg::display(&i),
			))?;
			Some((name, count))
		})
		.collect()
}

/// A 32-bit integer `sysctl` value by name.
#[cfg(target_os = "macos")]
fn sysctl_u32(name: &str) -> Option<u32> {
	let name = std::ffi::CString::new(name).ok()?;
	let mut value: u32 = 0;
	let mut len = size_of::<u32>();
	// SAFETY: `name` is NUL-terminated, `value` is a writable u32 and `len`
	// its size; sysctl writes at most `len` bytes and stores the length.
	let rc = unsafe {
		libc::sysctlbyname(
			name.as_ptr(),
			(&raw mut value).cast(),
			&raw mut len,
			std::ptr::null_mut(),
			0,
		)
	};
	(rc == 0 && len == size_of::<u32>()).then_some(value)
}

/// A string `sysctl` value by name.
#[cfg(target_os = "macos")]
fn sysctl_string(name: &str) -> Option<String> {
	let name = std::ffi::CString::new(name).ok()?;
	let mut buf = [0u8; 64];
	let mut len = buf.len();
	// SAFETY: `name` is NUL-terminated, `buf` is writable for `len` bytes;
	// sysctl writes at most `len` bytes and stores the length.
	let rc = unsafe {
		libc::sysctlbyname(
			name.as_ptr(),
			buf.as_mut_ptr().cast(),
			&raw mut len,
			std::ptr::null_mut(),
			0,
		)
	};
	if rc != 0 {
		return None;
	}
	let text = buf.get(..len)?;
	let text = text.split(|&b| b == 0).next().unwrap_or(text);
	Some(String::from_utf8_lossy(text).into_owned())
}

/// Mounts the card's skeleton into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Parts {
	let viewbox = format!("0 0 {} {}", CHART.w, CHART.h);
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{tr!("widgets.cards_cpu.cpu")}</span>
			<span ref=chip class="wgc-cpu-chip"/>
		</div>
	);
	let hero = ui!(ui, body =>
		<div class="wgc-hero">
			<span ref=num class="wgc-num"/>
			<span ref=unit class="wgc-unit"/>
			<span ref=cap class="wgc-cap"><span ref=ll class="wgc-cpu-ll">{tr!("widgets.cards_cpu.load")}</span><span ref=load/></span>
		</div>
	);
	let chart = ui!(ui, body =>
		<div class="wgc-cpu-chart">
			<svg class="wgc-spark" viewBox={viewbox} aria-hidden="true">
				<path ref=area class="wgc-cpu-area" fill="currentColor" fill-opacity="0.14" stroke="none"/>
				<path ref=avg class="wgc-cpu-avg" fill="none" stroke="currentColor" stroke-width="1" stroke-dasharray="2 3"/>
				<path ref=line fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>
			</svg>
			<div class="wgc-cpu-axis">
				<span ref=span/>
				<span ref=stats class="wgc-cpu-stats">
					<span class="wgc-cpu-sk">{tr!("widgets.cards_cpu.avg")}</span>
					<span ref=mean class="wgc-cpu-sv"/>
					<span class="wgc-cpu-sk">{tr!("widgets.cards_cpu.peak")}</span>
					<span ref=peak class="wgc-cpu-sv"/>
				</span>
			</div>
		</div>
	);
	let cores = ui!(ui, body =>
		<div class="wgc-sec wgc-cpu-cores">
			<div class="wgc-sh">
				<span ref=count/>
				<span ref=kinds class="wgc-cpu-kinds"/>
			</div>
			<div ref=bars class="wgc-cpu-bars" aria-hidden="true"/>
		</div>
	);
	let top = ui!(ui, body =>
		<div class="wgc-sec wgc-cpu-top">
			<div class="wgc-sh"><span>{tr!("widgets.cards_cpu.top_processes")}</span><span class="wgc-cpu-col">{tr!("widgets.cards_cpu.cpu_2")}</span></div>
			<div ref=list class="wgc-cpu-list"/>
			<div ref=note class="wgc-cpu-note">{tr!("widgets.cards_cpu.reading_processes")}</div>
		</div>
	);
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span ref=uptime class="wgc-hint wgc-cpu-up"/>
			<button ref=open class="wgc-btn" title={tr!("widgets.cards_cpu.new_task_manager_block")}>
				<i:activity/>
				<span>{tr!("widgets.cards_cpu.task_manager")}</span>
			</button>
		</div>
	);
	glyph_into(ui, head.ico, &Glyph::Icon(Builtin::Cpu.icon()));
	ui.set_text(
		chart.span,
		&tr!("widgets.cards_cpu.last_s", value = stencil_i18n::Arg::display(&(SPAN * STEP_SECS)),),
	);
	ui.on(foot.open, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::close(app);
		crate::view::procs::open(app);
	});
	Parts {
		chip:   head.chip,
		num:    hero.num,
		unit:   hero.unit,
		cap:    hero.cap,
		ll:     hero.ll,
		load:   hero.load,
		chart:  chart.root,
		area:   chart.area,
		line:   chart.line,
		avg:    chart.avg,
		stats:  chart.stats,
		mean:   chart.mean,
		peak:   chart.peak,
		count:  cores.count,
		kinds:  cores.kinds,
		bars:   cores.bars,
		fills:  Vec::new(),
		top:    top.root,
		list:   top.list,
		note:   top.note,
		rows:   Vec::new(),
		uptime: foot.uptime,
	}
}

/// Brings `p` up to date with `s`.
fn draw(ui: &mut Ui<Tern>, p: &mut Parts, s: &Shown) {
	ui.set_text(p.chip, &s.chip.brand);

	// The use now, the load beside it.
	if let Some(v) = s.now {
		ui.set_text(p.num, &format!("{:.0}", v * 100.0));
		ui.set_text(p.unit, "%");
	} else {
		ui.set_text(p.num, "–");
		ui.set_text(p.unit, "");
	}
	let load = match (s.now, s.load) {
		(None, _) => tr!("widgets.cards_cpu.measuring").into_owned(),
		(Some(_), Some([one, five, fifteen])) => format!("{one:.2} {five:.2} {fifteen:.2}"),
		(Some(_), None) => String::new(),
	};
	ui.set_text(p.load, &load);
	let loaded = s.now.is_some() && s.load.is_some();
	ui.set_attr(p.ll, "hidden", !loaded);
	if loaded {
		ui.set_attr(p.cap, "title", tr!("widgets.cards_cpu.load_average_over_1_5_and_15_minutes"));
	} else {
		ui.remove_attr(p.cap, "title");
	}

	// The graph.
	match s.level {
		Some(level) => ui.set_attr(p.chart, "data-level", level),
		None => ui.remove_attr(p.chart, "data-level"),
	}
	let (line, area, avg, stats) = chart(&s.series);
	ui.set_attr(p.line, "d", line);
	ui.set_attr(p.area, "d", area);
	ui.set_attr(p.avg, "d", avg);
	ui.set_attr(p.stats, "hidden", stats.is_none());
	if let Some((mean, peak)) = stats {
		ui.set_text(p.mean, &format!("{:.0}%", mean * 100.0));
		ui.set_text(p.peak, &format!("{:.0}%", peak * 100.0));
	}

	// The cores.
	ui.set_text(p.count, &match s.cores {
		0 => String::from("Cores"),
		1 => tr!("widgets.cards_cpu.label_1_core").into_owned(),
		n => tr!("widgets.cards_cpu.cores", n = stencil_i18n::Arg::display(&n)),
	});
	ui.set_text(p.kinds, &s.chip.kinds);
	let sample = match &s.procs {
		Procs::Sampled(sample) => Some(sample),
		Procs::Unsupported | Procs::Reading => None,
	};
	let columns = sample.map_or(s.cores, |x| x.cores.len());
	if p.fills.len() != columns {
		let bars = p.bars;
		ui.clear_children(bars);
		ui.toggle_class(bars, "many", columns > 24);
		p.fills = (0..columns)
			.map(|_| {
				ui!(ui, bars => <span class="wgc-cpu-core"><span ref=fill class="wgc-cpu-cf"/></span>)
					.fill
			})
			.collect();
	}
	for (i, &fill) in p.fills.iter().enumerate() {
		let v = sample.and_then(|x| x.cores.get(i)).copied().unwrap_or(0);
		ui.style(fill)
			.set(Property::Height, Length::Percent(f32::from(v)));
		match v {
			v if v >= LEVELS.1 => ui.set_attr(fill, "data-level", "bad"),
			v if v >= LEVELS.0 => ui.set_attr(fill, "data-level", "warn"),
			_ => ui.remove_attr(fill, "data-level"),
		}
	}

	// The busiest processes.
	ui.set_attr(p.top, "hidden", matches!(s.procs, Procs::Unsupported));
	let top = sample.map_or(&[][..], |x| x.top.as_slice());
	ui.set_attr(p.note, "hidden", sample.is_some_and(|x| !x.top.is_empty()));
	ui.set_text(
		p.note,
		&if sample.is_some() {
			tr!("widgets.cards_cpu.nothing_is_busy")
		} else {
			tr!("widgets.cards_cpu.reading_processes")
		},
	);
	let list = p.list;
	while p.rows.len() < top.len() {
		let r = ui!(ui, list =>
			<div class="wgc-row wgc-cpu-pr">
				<span ref=ico class="wgc-cpu-pi" aria-hidden="true"/>
				<span ref=name class="wgc-cpu-pn"/>
				<span ref=what class="wgc-cpu-pa"/>
				<span ref=val class="wgc-v"/>
			</div>
		);
		p.rows.push(Row {
			root: r.root,
			ico:  r.ico,
			icon: None,
			name: r.name,
			what: r.what,
			val:  r.val,
		});
	}
	for row in p.rows.drain(top.len()..) {
		ui.remove(row.root);
	}
	for (row, t) in p.rows.iter_mut().zip(top) {
		if row.icon != Some(t.icon) {
			ui.clear_children(row.ico);
			glyph_into(ui, row.ico, &Glyph::Icon(t.icon));
			row.icon = Some(t.icon);
		}
		ui.set_text(row.name, &t.name);
		ui.set_text(row.what, &t.what);
		ui.set_text(row.val, &t.share);
	}

	// The foot.
	let up = sample.map_or("", |x| x.uptime.as_str());
	ui.set_text(
		p.uptime,
		&if up.is_empty() {
			String::new()
		} else {
			tr!("widgets.cards_cpu.up", up = stencil_i18n::Arg::display(&up))
		},
	);
}

/// The graph of `series` (0–1, oldest first, its newest on the right edge,
/// [`SPAN`] samples across): its line, its area, the dashed line at its
/// average, and that average and the peak (0–1; none without samples).
fn chart(series: &[f32]) -> (String, String, String, Option<(f32, f32)>) {
	let DSize { w, h } = CHART;
	let n = series.len().min(SPAN);
	let recent = &series[series.len() - n..];
	let y = |share: f32| (1.0 + f64::from(share.clamp(0.0, 1.0)) * (h - 2.0)) / h;
	let points: Vec<_> = recent
		.iter()
		.enumerate()
		.map(|(i, &share)| Some(DVec2::new(stencil_kit::meter::at(SPAN - n + i, SPAN), y(share))))
		.collect();
	let (line, area) = stencil_kit::meter::paths(&points, w, h, h);
	if recent.is_empty() {
		return (line, area, String::new(), None);
	}
	#[expect(clippy::cast_precision_loss, reason = "at most SPAN samples")]
	let mean = recent.iter().sum::<f32>() / recent.len() as f32;
	let peak = recent.iter().copied().fold(0.0, f32::max);
	let x0 = stencil_kit::meter::at(SPAN - n, SPAN) * w;
	let avg = format!("M{x0:.1} {:.1}H{w:.1}", (1.0 - y(mean)) * h);
	(line, area, avg, Some((mean, peak)))
}

#[cfg(test)]
mod tests {
	use super::{uptime, what};

	#[test]
	fn a_command_names_its_first_argument_that_is_not_a_flag() {
		let cmd = |args: &[&str]| args.iter().map(|&a| a.to_owned()).collect::<Vec<_>>();
		assert_eq!(what(&cmd(&["cargo", "build", "-p", "x"])), "build");
		assert_eq!(what(&cmd(&["node", "--inspect", "/a/b/vite.js", "dev"])), "vite.js");
		assert_eq!(what(&cmd(&["Helper", "--type=gpu"])), "");
		assert_eq!(what(&cmd(&["WebProcess", "5"])), "");
		assert_eq!(what(&[]), "");
	}

	#[test]
	fn uptime_keeps_its_two_largest_units() {
		assert_eq!(uptime(0), "");
		assert_eq!(uptime(59 * 60), "59m");
		assert_eq!(uptime(5 * 3600 + 12 * 60), "5h 12m");
		assert_eq!(uptime(3 * 86_400 + 4 * 3600 + 17 * 60), "3d 4h");
	}
}
