//! The GPU widget's card: the bar's one percentage opened up into what a
//! graphics processor's status menu tells. The GPU (the adapter Tern renders
//! with, and its cores where the system says), how busy it is now
//! with the last [`SPAN`] samples drawn under it (their average and peak),
//! the memory it holds, the renderer Tern draws with (warning when that is
//! the CPU), and which apps keep it busy, so the useful next step, the
//! task manager sorted by GPU, is one click away. Rendering settings sit
//! behind the gear.
//!
//! The device figures are the meters' samples (`feeds.vitals`). Which apps
//! use the GPU takes the process table, so the card runs its own
//! [`super::super::feeds::ProcFeed`] only while it shows (every [`EVERY`],
//! waking the window with the widgets' wake); `widgets fixture` shows fixed
//! apps and adapter instead ([`FIXTURE`], [`FIXTURE_ADAPTER`]), so its shots
//! are the same on every machine. Platforms without per-process GPU accounting
//! drop that section; without a device reading the card says so and keeps the
//! facts it has.
//!
//! For a remote host the device figures and apps are that host's; the head
//! names the host instead of an adapter, and the renderer, driver and
//! rendering-settings gear (this window's) are hidden.

use std::{collections::HashMap, fmt::Write as _};

use stencil_i18n::tr;
use stencil_math::{DSize, DVec2};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{super::draw::SPAN, Card, Cx, Tern};
use crate::{
	session::procs::Column,
	view::{prefs, procs::units},
	widgets::{Builtin, Style},
};

/// How often the card samples the process table while it shows.
const EVERY: std::time::Duration = std::time::Duration::from_secs(2);
/// The most apps the card lists.
const TOP: usize = 5;
/// The chart's box (the card's width less its padding, by its height).
const CHART: DSize = DSize::new(272.0, 44.0);
/// Apps `widgets fixture` shows using the GPU: name and percent, `None`
/// naming Tern itself.
const FIXTURE: [(Option<&str>, f32); 4] =
	[(Some("WindowServer"), 14.2), (None, 6.8), (Some("Safari"), 3.1), (Some("Figma"), 1.4)];
/// The adapter `widgets fixture` shows (the fixture's meters have its 18 GPU
/// cores), whatever the machine shooting it renders with.
const FIXTURE_ADAPTER: (&str, &str) = ("Apple M3 Pro", "Metal");

/// The GPU widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(Gpu::default())
}

/// The GPU card: what it shows, its sampler and its parts.
#[derive(Default)]
struct Gpu {
	/// What it shows.
	model:   Model,
	/// The process sampler, while it shows (not under the fixture).
	#[cfg(desktop)]
	monitor: Option<super::super::feeds::ProcFeed>,
	/// Its parts, once painted.
	parts:   Option<Parts>,
	/// What it last painted.
	painted: Option<Model>,
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
	/// The remote host the meters show, `None` for this machine.
	host:    Option<String>,
	/// The adapter the window renders with, once the driver said (never for
	/// a remote host).
	adapter: Option<Adapter>,
	/// The GPU's cores, where the system says.
	cores:   Option<u32>,
	/// How busy it is.
	load:    Load,
	/// The memory it has in use, where the system says.
	memory:  Option<u64>,
	/// Which apps keep it busy.
	apps:    Apps,
}

/// The adapter Tern renders with.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Adapter {
	/// Its name ("Apple M4 Max").
	name:     String,
	/// The graphics API ("Metal").
	backend:  &'static str,
	/// The driver, when the backend says.
	driver:   String,
	/// It rasterizes on the CPU.
	software: bool,
}

/// How busy the GPU is.
#[derive(Clone, Debug, Default, PartialEq)]
enum Load {
	/// No sample yet.
	#[default]
	Waiting,
	/// The system gives no device reading.
	Unknown,
	/// The latest reading and the recent ones.
	Known(Busy),
}

/// The GPU's recent load.
#[derive(Clone, Debug, PartialEq)]
struct Busy {
	/// Percent now, whole.
	now:   u32,
	/// The samples' average, whole percent.
	avg:   u32,
	/// Their peak, whole percent.
	peak:  u32,
	/// `data-level` (`warn`, `bad`), as the bar's meter has it.
	level: Option<&'static str>,
	/// The chart's line path.
	line:  String,
	/// Its area path.
	area:  String,
	/// The newest point (x, y in the chart's box).
	last:  DVec2,
	/// How many seconds the samples span.
	span:  u64,
}

/// Which apps use the GPU.
#[derive(Clone, Debug, Default, PartialEq)]
enum Apps {
	/// The platform has no per-process GPU figures.
	#[default]
	Unknown,
	/// Sampling, no two samples to compare yet.
	#[cfg_attr(not(desktop), expect(dead_code, reason = "only the desktop sampler measures"))]
	Measuring,
	/// The busiest, most first (possibly none).
	Top(Vec<App>),
}

/// An app using the GPU (its processes of one name together).
#[derive(Clone, Debug, PartialEq, Eq)]
struct App {
	/// Its name.
	name:   String,
	/// Its share of the GPU in tenths of a percent.
	tenths: u32,
	/// It is Tern.
	me:     bool,
}

/// The card's parts, mounted once.
struct Parts {
	/// `.wgc-sub`: the adapter's name (or the remote host's), cores and API.
	sub:    NodeId,
	/// The rendering settings' gear.
	gear:   NodeId,
	/// `.wgc-hero`.
	hero:   NodeId,
	/// `.wgc-num`.
	num:    NodeId,
	/// `.wgc-cap`'s average.
	avg:    NodeId,
	/// `.wgc-cap`'s peak.
	peak:   NodeId,
	/// The chart (`.wgc-gpu-chart`).
	chart:  NodeId,
	/// The chart's line.
	line:   NodeId,
	/// The chart's area.
	area:   NodeId,
	/// The newest sample's dot.
	dot:    NodeId,
	/// The axis's oldest label.
	since:  NodeId,
	/// What it says without a reading (`.wgc-empty`).
	empty:  NodeId,
	/// The memory's row and value.
	memory: (NodeId, NodeId),
	/// The renderer's row and value.
	render: (NodeId, NodeId),
	/// The driver's row and value.
	driver: (NodeId, NodeId),
	/// The apps' section.
	apps:   NodeId,
	/// Its list.
	list:   NodeId,
}

impl Card for Gpu {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let feeds = &cx.app.widgets.feeds;
		let vitals = &feeds.vitals;
		let latest = vitals.back();
		let host = super::super::feeds::remote(cx.app).map(str::to_owned);
		let (apps, adapter) = if feeds.fixed() {
			let (name, backend) = FIXTURE_ADAPTER;
			let adapter =
				Adapter { name: name.to_owned(), backend, driver: String::new(), software: false };
			(fixture(), Some(adapter))
		} else if host.is_some() {
			(self.apps(cx), None)
		} else {
			let adapter = prefs::gpu(cx.app).map(|info| Adapter {
				name:     info.name.clone(),
				backend:  info.backend,
				driver:   info.driver.clone(),
				software: info.software,
			});
			(self.apps(cx), adapter)
		};
		let model = Model {
			host,
			adapter,
			cores: latest.and_then(|v| v.gpu_cores),
			load: match latest {
				None => Load::Waiting,
				Some(now) => now
					.gpu
					.map_or(Load::Unknown, |gpu| Load::Known(busy(cx, vitals, gpu))),
			},
			memory: latest.and_then(|v| v.gpu_memory),
			apps,
		};
		let changed = self.painted.as_ref() != Some(&model);
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let p = self.parts.get_or_insert_with(|| mount(ui, body));
		let old = self.painted.take();
		let m = &self.model;
		paint_head(ui, p, m);
		paint_load(ui, p, old.as_ref().map(|o| &o.load), &m.load);
		paint_facts(ui, p, m);
		if old.as_ref().is_none_or(|o| o.apps != m.apps) {
			paint_apps(ui, p, &m.apps);
		}
		self.painted = Some(self.model.clone());
	}
}

impl Gpu {
	/// Which apps use the GPU, from the card's sampler (started on the
	/// first read).
	#[cfg(desktop)]
	fn apps(&mut self, cx: &Cx<'_>) -> Apps {
		use super::super::feeds::ProcFeed;
		if self.monitor.as_ref().is_none_or(|m| !m.follows(cx.app)) {
			self.monitor = ProcFeed::start(cx.app, EVERY);
		}
		let Some(monitor) = &self.monitor else {
			return Apps::Unknown;
		};
		let Some(snapshot) = monitor.latest() else {
			return Apps::Measuring;
		};
		if snapshot.procs.iter().all(|p| p.gpu.is_none()) {
			return Apps::Unknown;
		}
		// GPU time is measured between two samples: the first has none.
		if snapshot.seq < 2 {
			return Apps::Measuring;
		}
		let me = monitor.here().then(std::process::id);
		top(
			snapshot
				.procs
				.iter()
				.filter_map(|p| Some((p.name.as_str(), p.gpu?, Some(p.pid) == me))),
		)
	}

	/// This platform samples no processes.
	#[cfg(not(desktop))]
	#[expect(
		clippy::unused_self,
		clippy::needless_pass_by_ref_mut,
		clippy::missing_const_for_fn,
		reason = "the desktop sampler's signature"
	)]
	fn apps(&mut self, _: &Cx<'_>) -> Apps {
		Apps::Unknown
	}
}

/// The [`TOP`] apps by GPU share of `procs` (name, percent, is Tern),
/// processes of one name together, those under 0.1% left out.
fn top<'a>(procs: impl Iterator<Item = (&'a str, f32, bool)>) -> Apps {
	let mut apps: HashMap<&str, (f32, bool)> = HashMap::new();
	for (name, busy, me) in procs {
		let app = apps.entry(name).or_default();
		app.0 += busy;
		app.1 |= me;
	}
	let mut apps: Vec<App> = apps
		.into_iter()
		.filter_map(|(name, (busy, me))| {
			#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0–100%")]
			let tenths = (busy.clamp(0.0, 100.0) * 10.0).round() as u32;
			(tenths > 0).then(|| App { name: name.to_owned(), tenths, me })
		})
		.collect();
	apps.sort_by(|a, b| b.tenths.cmp(&a.tenths).then_with(|| a.name.cmp(&b.name)));
	apps.truncate(TOP);
	Apps::Top(apps)
}

/// The apps `widgets fixture` shows.
fn fixture() -> Apps {
	top(
		FIXTURE
			.iter()
			.map(|&(name, busy)| (name.unwrap_or("Tern"), busy, name.is_none())),
	)
}

/// The GPU's recent load from the meters' `history`, `now` percent the
/// newest.
fn busy(
	cx: &Cx<'_>,
	history: &std::collections::VecDeque<stencil_procs::Vitals>,
	now: f32,
) -> Busy {
	let series: Vec<f32> = history
		.iter()
		.map(|s| s.gpu.unwrap_or(0.0).clamp(0.0, 100.0))
		.collect();
	#[expect(clippy::cast_precision_loss, reason = "at most SPAN samples")]
	let avg = series.iter().sum::<f32>() / series.len().max(1) as f32;
	let peak = series.iter().copied().fold(0.0, f32::max);
	let DSize { w, h } = CHART;
	let n = series.len().min(SPAN);
	let points: Vec<_> = series[series.len() - n..]
		.iter()
		.enumerate()
		.map(|(i, &v)| {
			let x = stencil_kit::meter::at(SPAN - n + i, SPAN);
			// A pixel off the floor and the ceiling, so the stroke shows whole.
			let y = (1.5 + f64::from(v / 100.0) * (h - 3.0)) / h;
			Some(DVec2::new(x, y))
		})
		.collect();
	let (line, area) = stencil_kit::meter::paths(&points, w, h, h);
	let last = points
		.last()
		.copied()
		.flatten()
		.map_or_else(|| DVec2::new(w, h), |p| DVec2::new(p.x * w, (1.0 - p.y) * h));
	let level = match super::super::face::builtin(cx, Builtin::Gpu, Style::Graph) {
		super::super::draw::Face::Meter(m, _) => m.level,
		_ => None,
	};
	#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "0–100%")]
	let whole = |v: f32| v.clamp(0.0, 100.0).round() as u32;
	Busy {
		now: whole(now),
		avg: whole(avg),
		peak: whole(peak),
		level,
		line,
		area,
		last,
		span: (n as u64).saturating_sub(1) * EVERY.as_secs(),
	}
}

/// Mounts the card's skeleton into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Parts {
	let viewbox = format!("0 0 {} {}", CHART.w, CHART.h);
	let DSize { w, h } = CHART;
	let grid = |f: f64| format!("{:.1}", (h - 1.5) - f * (h - 3.0));
	let head = ui!(ui, body =>
		<div class="wgc-head">
			<span class="wgc-ico" aria-hidden="true"><i:monitor/></span>
			<div class="wgc-name">
				<span class="wgc-title">{tr!("widgets.cards_gpu.gpu")}</span>
				<span ref=sub class="wgc-sub"/>
			</div>
			<div class="wgc-tools">
				<button ref=gear class="wgc-act" aria-label={tr!("widgets.cards_gpu.rendering_settings")} title={tr!("widgets.cards_gpu.rendering_settings")}><i:gear/></button>
			</div>
		</div>
	);
	let hero = ui!(ui, body =>
		<div class="wgc-hero">
			<span ref=num class="wgc-num"/>
			<span class="wgc-unit">"%"</span>
			<span class="wgc-cap wgc-gpu-stats">
				<span class="wgc-gpu-sk">{tr!("widgets.cards_gpu.avg")}</span>
				<span ref=avg class="wgc-gpu-sv"/>
				<span class="wgc-gpu-sk">{tr!("widgets.cards_gpu.peak")}</span>
				<span ref=peak class="wgc-gpu-sv"/>
			</span>
		</div>
	);
	let chart = ui!(ui, body =>
		<div class="wgc-gpu-chart">
			<svg class="wgc-spark wgc-gpu-spark" viewBox={viewbox} aria-hidden="true">
				<line class="wgc-gpu-grid" x1="0" x2={format!("{w}")} y1={grid(0.5)} y2={grid(0.5)} stroke="currentColor" stroke-width="1" stroke-dasharray="2 3"/>
				<line class="wgc-gpu-base" x1="0" x2={format!("{w}")} y1={format!("{:.1}", h - 0.5)} y2={format!("{:.1}", h - 0.5)} stroke="currentColor" stroke-width="1"/>
				<path ref=area class="wgc-gpu-area" fill="currentColor" fill-opacity="0.14" stroke="none"/>
				<path ref=line class="wgc-gpu-line" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>
				<circle ref=dot class="wgc-gpu-dot" r="2.5" fill="currentColor"/>
			</svg>
			<div class="wgc-gpu-axis">
				<span ref=since/>
				<span>{tr!("widgets.cards_gpu.now")}</span>
			</div>
		</div>
	);
	let empty = ui!(ui, body => <div class="wgc-empty wgc-gpu-none"/>).root;
	let facts = ui!(ui, body =>
		<div class="wgc-sec wgc-gpu-facts">
			<div ref=mem_row class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_gpu.memory_in_use")}</span><span ref=mem class="wgc-v"/></div>
			<div ref=render_row class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_gpu.tern_renders_with")}</span><span ref=render class="wgc-v"/></div>
			<div ref=driver_row class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_gpu.driver")}</span><span ref=driver class="wgc-v"/></div>
		</div>
	);
	let apps = ui!(ui, body =>
		<div class="wgc-sec wgc-gpu-apps">
			<div class="wgc-sh"><span>{tr!("widgets.cards_gpu.using_the_gpu")}</span><span class="wgc-gpu-shr">{tr!("widgets.cards_gpu.share_of_time")}</span></div>
			<div ref=list class="wgc-gpu-list"/>
		</div>
	);
	let foot = ui!(ui, body =>
		<div class="wgc-foot">
			<span class="wgc-hint">{tr!(
				"widgets.cards_gpu.updated_every_s",
				value = stencil_i18n::Arg::display(&(EVERY.as_secs())),
			)}</span>
			<button ref=open class="wgc-btn" title={tr!("widgets.cards_gpu.open_a_task_manager_sorted_by_gpu")}><i:activity/><span>{tr!("widgets.cards_gpu.task_manager")}</span></button>
		</div>
	);
	ui.on(head.gear, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::close(app);
		prefs::open(app, Some(prefs::Page::Advanced));
	});
	ui.on(foot.open, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
		ev.stop();
		super::close(app);
		let id = app.session.new_procs();
		app.session.sort_procs(id, Column::Gpu);
		app.render();
	});
	Parts {
		sub: head.sub,
		gear: head.gear,
		hero: hero.root,
		num: hero.num,
		avg: hero.avg,
		peak: hero.peak,
		chart: chart.root,
		line: chart.line,
		area: chart.area,
		dot: chart.dot,
		since: chart.since,
		empty,
		memory: (facts.mem_row, facts.mem),
		render: (facts.render_row, facts.render),
		driver: (facts.driver_row, facts.driver),
		apps: apps.root,
		list: apps.list,
	}
}

/// The head's sub line: the GPU's name, its cores and API
/// (`Apple M3 Pro · 18-core GPU · Metal`); a CPU renderer is no GPU, so it
/// names none (the renderer's row warns). A remote host is named in the
/// adapter's place, and the gear (this window's settings) hides.
fn paint_head(ui: &mut Ui<Tern>, p: &Parts, m: &Model) {
	let gpu = m.adapter.as_ref().filter(|a| !a.software);
	let mut sub = String::new();
	if let Some(host) = &m.host {
		sub.push_str(host);
	} else if let Some(a) = gpu.filter(|a| !a.name.is_empty()) {
		sub.push_str(&a.name);
	}
	if m.host.is_some() {
		ui.set_attr(p.gear, "hidden", "");
	} else {
		ui.remove_attr(p.gear, "hidden");
	}
	if let Some(cores) = m.cores {
		if !sub.is_empty() {
			sub.push_str(" · ");
		}
		let _ = write!(sub, "{cores}-core GPU");
	}
	if let Some(a) = gpu {
		if !sub.is_empty() {
			sub.push_str(" · ");
		}
		sub.push_str(a.backend);
	}
	ui.toggle_class(p.sub, "wgc-gpu-off", sub.is_empty());
	ui.set_text(p.sub, &sub);
}

/// The hero figure and the chart, or what stands in without a reading.
fn paint_load(ui: &mut Ui<Tern>, p: &Parts, old: Option<&Load>, load: &Load) {
	if old == Some(load) {
		return;
	}
	let busy = match load {
		Load::Known(busy) => Some(busy),
		Load::Waiting | Load::Unknown => None,
	};
	ui.toggle_class(p.hero, "wgc-gpu-off", busy.is_none());
	ui.toggle_class(p.chart, "wgc-gpu-off", busy.is_none());
	ui.toggle_class(p.empty, "wgc-gpu-off", busy.is_some());
	let Some(b) = busy else {
		ui.set_text(
			p.empty,
			&if *load == Load::Waiting {
				tr!("widgets.cards_gpu.waiting_for_the_first_reading")
			} else {
				tr!("widgets.cards_gpu.gpu_unavailable")
			},
		);
		return;
	};
	for node in [p.hero, p.chart] {
		match b.level {
			Some(level) => ui.set_attr(node, "data-level", level),
			None => ui.remove_attr(node, "data-level"),
		}
	}
	ui.set_text(p.num, &b.now.to_string());
	ui.set_text(p.avg, &format!("{}%", b.avg));
	ui.set_text(p.peak, &format!("{}%", b.peak));
	ui.set_attr(p.line, "d", b.line.clone());
	ui.set_attr(p.area, "d", b.area.clone());
	ui.set_attr(p.dot, "cx", format!("{:.1}", b.last.x.min(CHART.w - 3.0)));
	ui.set_attr(p.dot, "cy", format!("{:.1}", b.last.y));
	ui.set_text(
		p.since,
		&tr!(
			"widgets.cards_gpu.s_ago",
			value = stencil_i18n::Arg::display(&(b.span.max(EVERY.as_secs()))),
		),
	);
}

/// The facts' rows: memory, the renderer and its driver.
fn paint_facts(ui: &mut Ui<Tern>, p: &Parts, m: &Model) {
	ui.toggle_class(p.memory.0, "wgc-gpu-off", m.memory.is_none());
	if let Some(bytes) = m.memory {
		ui.set_text(p.memory.1, &units::size(bytes));
	}
	let render = m.adapter.as_ref().map(|a| {
		if a.software {
			tr!("widgets.cards_gpu.cpu", value = stencil_i18n::Arg::display(&a.name))
		} else {
			a.backend.to_owned()
		}
	});
	ui.toggle_class(p.render.0, "wgc-gpu-off", render.is_none());
	ui.toggle_class(p.render.0, "wgc-gpu-cpu", m.adapter.as_ref().is_some_and(|a| a.software));
	ui.set_text(p.render.1, render.as_deref().unwrap_or_default());
	let driver = m.adapter.as_ref().map_or("", |a| a.driver.as_str());
	ui.toggle_class(p.driver.0, "wgc-gpu-off", driver.is_empty());
	ui.set_text(p.driver.1, driver);
}

/// The apps' section, rebuilt.
fn paint_apps(ui: &mut Ui<Tern>, p: &Parts, apps: &Apps) {
	ui.toggle_class(p.apps, "wgc-gpu-off", *apps == Apps::Unknown);
	ui.clear_children(p.list);
	let top = match apps {
		Apps::Unknown => return,
		Apps::Measuring => {
			ui!(ui, p.list => <div class="wgc-gpu-quiet">{tr!("widgets.cards_gpu.measuring")}</div>);
			return;
		},
		Apps::Top(top) if top.is_empty() => {
			ui!(ui, p.list => <div class="wgc-gpu-quiet">{tr!("widgets.cards_gpu.no_app_is_drawing_on_it_right_now")}</div>);
			return;
		},
		Apps::Top(top) => top,
	};
	for app in top {
		let r = ui!(ui, p.list =>
			<div class="wgc-row wgc-gpu-app">
				<span ref=name class="wgc-k">{app.name.clone()}</span>
				<span class="wgc-gpu-bar"><span ref=fill class="wgc-fill"/></span>
				<span class="wgc-v">{format!("{}.{}%", app.tenths / 10, app.tenths % 10)}</span>
			</div>
		);
		#[expect(clippy::cast_precision_loss, reason = "tenths of a percent")]
		let pct = app.tenths as f32 / 10.0;
		ui.style(r.fill).var("--v", pct.clamp(0.0, 100.0) / 100.0);
		if app.me {
			ui.add_class(r.root, "wgc-gpu-mine");
			ui!(ui, r.name => <span class="wgc-gpu-me">{tr!("widgets.cards_gpu.this_app")}</span>);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn gpu_card_top_groups_names_and_drops_idle() {
		let Apps::Top(apps) = top(
			[
				("Safari", 1.0, false),
				("Tern", 2.04, true),
				("Safari", 1.5, false),
				("idle", 0.04, false),
			]
			.into_iter(),
		) else {
			panic!("top lists");
		};
		let got: Vec<_> = apps
			.iter()
			.map(|a| (a.name.as_str(), a.tenths, a.me))
			.collect();
		assert_eq!(got, [("Safari", 25, false), ("Tern", 20, true)]);
	}
}
