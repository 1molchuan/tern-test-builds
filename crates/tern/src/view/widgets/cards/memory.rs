//! The Memory widget's card: how much of the meters' host's memory is in use,
//! what holds it and who. For a remote host every figure and app is that
//! host's (its daemon samples the processes).
//!
//! - The headline is the used memory against the installed (`25.9 GB of 36 GB`)
//!   and what is left; the head says the memory pressure where the OS tells it
//!   (macOS), the one figure that says whether memory is short.
//! - A segmented bar splits physical memory the way Activity Monitor does (app,
//!   wired, compressed, cached files; free is the empty track), with a legend
//!   of the amounts; elsewhere it is used against free.
//! - The last [`SPAN`] samples of the used share as a graph, its peak, and swap
//!   in use.
//! - The apps holding the most memory: processes summed per app bundle
//!   (Chrome's helpers count as Chrome) or per name, from a
//!   [`super::super::feeds::ProcFeed`] the card runs while it shows, waking the
//!   window ([`super::super::feeds::Feeds::wake`]) after each sample. Fixed
//!   data stands in for scenarios.
//! - Task manager opens a task-manager block sorted by memory.
//!
//! Every figure comes from the bar's own samples ([`Vitals`]) except the
//! apps; [`MemoryCard::read`] turns them into the strings it shows and
//! [`MemoryCard::paint`] updates the nodes it mounted once.

#[cfg(desktop)]
use std::collections::HashMap;

use stencil_i18n::tr;
use stencil_math::{DSize, DVec2};
#[cfg(desktop)]
use stencil_procs::Proc;
use stencil_procs::{MemoryParts, Pressure, Vitals};
use stencil_tern_icons::Icon;
use stencil_ui::{Event, EventKind, NodeId, Ui, ui};

use super::{super::draw::SPAN, Card, glyph_into};
use crate::{
	session::procs::Column,
	view::{
		Tern,
		widgets::{
			draw::{Face, Glyph},
			face::{self, Cx},
		},
	},
	widgets::{Builtin, Style},
};

/// How many apps the card lists.
const TOP: usize = 5;
/// Seconds between the bar's samples (`feeds::EVERY`), for the graph's span.
const EVERY_S: usize = 2;
/// The graph's drawing box (px): the card's width less its padding.
const SPARK: DSize = DSize::new(296.0, 32.0);
/// The least share of installed memory the graph spans, top to bottom.
const SPARK_RANGE: f32 = 0.2;
/// Bytes in a GB, as the bar counts them.
const GB: u64 = 1 << 30;

/// The Memory widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(MemoryCard::default())
}

/// The Memory card: what it read, what it painted, the nodes it paints
/// into and the process sampler behind its apps.
#[derive(Default)]
struct MemoryCard {
	/// What the last read took.
	model:   Model,
	/// What the last paint drew (`None` before the first).
	painted: Option<Model>,
	/// The nodes mounted on the first paint.
	parts:   Option<Parts>,
	/// The process sampler, started at the first read (not under fixed data).
	#[cfg(desktop)]
	monitor: Option<super::super::feeds::ProcFeed>,
	/// The sample the apps were last summed from.
	#[cfg(desktop)]
	seq:     u64,
}

/// What the card shows, as text and shares ready to paint.
#[derive(Clone, Debug, Default, PartialEq)]
struct Model {
	/// The figures, once the bar has a sample.
	now:    Option<Now>,
	/// The used share of each sample (0–1, oldest first).
	series: Vec<f32>,
	/// The apps holding the most memory.
	apps:   Apps,
}

/// The newest sample's figures, written out.
#[derive(Clone, Debug, PartialEq)]
struct Now {
	/// Memory pressure, where the OS tells.
	pressure: Option<Pressure>,
	/// Used memory's number (`25.9`).
	num:      String,
	/// Its unit and the installed memory (`GB of 36 GB`).
	unit:     String,
	/// What is left (`10.1 GB available`).
	cap:      String,
	/// `data-level` of the used share (`warn`, `bad`).
	level:    Option<&'static str>,
	/// The bar's segments and the legend's entries.
	keys:     Vec<Key>,
	/// The graph's span (`Last 80 s`).
	span:     String,
	/// The graph's peak (`Peak 25.9 GB`).
	peak:     String,
	/// Swap in use (`1.2 GB of 2 GB`), or that there is none.
	swap:     String,
}

/// One part of memory: a segment of the bar and an entry of the legend.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Key {
	/// `data-part`: `app`, `wired`, `compressed`, `cached`, `used`.
	part:  &'static str,
	/// What the legend calls it.
	label: std::borrow::Cow<'static, str>,
	/// Its amount (`12.1 GB`).
	value: String,
	/// Its share of installed memory, in tenths of a percent.
	share: u16,
}

/// The apps holding the most memory.
#[derive(Clone, Debug, Default, PartialEq)]
enum Apps {
	/// The first process sample hasn't landed.
	#[default]
	Waiting,
	/// No processes to read (this platform, or the host's out of reach).
	Off,
	/// The biggest [`TOP`], and how many processes there are.
	Top(Vec<App>, usize),
}

/// One app: its processes' memory summed.
#[derive(Clone, Debug, PartialEq, Eq)]
struct App {
	/// Its bundle's or process's name.
	name:  String,
	/// How many processes it runs.
	count: usize,
	/// Their resident memory (`4.6 GB`).
	value: String,
	/// Its share of the biggest app's, in tenths of a percent.
	share: u16,
}

/// The nodes the card updates.
struct Parts {
	/// The pressure badge (`data-p`).
	press:   NodeId,
	/// Its word.
	word:    NodeId,
	/// What shows before the first sample.
	wait:    NodeId,
	/// Everything else.
	main:    NodeId,
	/// The headline's number, unit and caption.
	num:     NodeId,
	/// See [`Parts::num`].
	unit:    NodeId,
	/// See [`Parts::num`].
	cap:     NodeId,
	/// The bar and its legend (`data-level`).
	split:   NodeId,
	/// Its segments.
	segs:    [NodeId; 4],
	/// The legend's entries: the entry, its swatch, label and value.
	keys:    [[NodeId; 4]; 4],
	/// The graph's span and peak.
	span:    NodeId,
	/// See [`Parts::span`].
	peak:    NodeId,
	/// The graph (`data-level`), its area and line.
	spark:   NodeId,
	/// See [`Parts::spark`].
	area:    NodeId,
	/// See [`Parts::spark`].
	line:    NodeId,
	/// Swap's value.
	swap:    NodeId,
	/// The apps' section, its process count and waiting line.
	apps:    NodeId,
	/// See [`Parts::apps`].
	procs:   NodeId,
	/// See [`Parts::apps`].
	pending: NodeId,
	/// The app rows: the row, name, count, gauge fill and value.
	rows:    Vec<[NodeId; 5]>,
}

impl Card for MemoryCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let feeds = &cx.app.widgets.feeds;
		let level = match face::builtin(cx, Builtin::Memory, Style::Bar) {
			Face::Meter(m, _) => m.level,
			_ => None,
		};
		let now = feeds.latest().map(|v| now(v, &feeds.vitals, level));
		let series = feeds
			.vitals
			.iter()
			.map(|v| share(v.memory_used, v.memory_total))
			.collect();
		let apps = if feeds.fixed() {
			#[cfg(desktop)]
			{
				self.monitor = None;
			}
			fixture()
		} else {
			self.apps(cx)
		};
		let model = Model { now, series, apps };
		let changed = self.painted.as_ref() != Some(&model);
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let parts = self.parts.get_or_insert_with(|| mount(ui, body));
		let was = self.painted.as_ref();
		let m = &self.model;
		match &m.now {
			None => {
				ui.remove_attr(parts.wait, "hidden");
				ui.set_attr(parts.main, "hidden", "");
				ui.set_attr(parts.press, "hidden", "");
			},
			Some(now) => {
				ui.set_attr(parts.wait, "hidden", "");
				ui.remove_attr(parts.main, "hidden");
				let old = was.and_then(|w| w.now.as_ref());
				paint_now(ui, parts, old, now);
			},
		}
		if was.is_none_or(|w| w.series != m.series) {
			let (line, area) = spark(&m.series);
			ui.set_attr(parts.area, "d", area);
			ui.set_attr(parts.line, "d", line);
		}
		if was.is_none_or(|w| w.apps != m.apps) {
			paint_apps(ui, parts, &m.apps);
		}
		self.painted = Some(self.model.clone());
	}
}

impl MemoryCard {
	/// The apps from the process sampler, starting it on the first call;
	/// summed again only when a new sample landed.
	#[cfg(desktop)]
	fn apps(&mut self, cx: &Cx<'_>) -> Apps {
		use super::super::feeds::ProcFeed;
		if self.monitor.as_ref().is_none_or(|m| !m.follows(cx.app)) {
			self.seq = 0;
			self.monitor = ProcFeed::start(cx.app, std::time::Duration::from_secs(EVERY_S as u64));
		}
		let Some(monitor) = &self.monitor else {
			return Apps::Off;
		};
		match monitor.latest() {
			Some(snap) if snap.seq != self.seq => {
				self.seq = snap.seq;
				top(&snap.procs)
			},
			Some(_) => self.model.apps.clone(),
			None => Apps::Waiting,
		}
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
		Apps::Off
	}
}

/// The figures of `v`, the newest of `history`; `level` the used share's.
fn now(
	v: &Vitals,
	history: &std::collections::VecDeque<Vitals>,
	level: Option<&'static str>,
) -> Now {
	let (num, unit) = split(v.memory_used);
	let keys = match v.memory_parts {
		Some(p) => parts(p, v.memory_total),
		None => vec![
			key("used", "Used".into(), v.memory_used, v.memory_total),
			key("free", "Free".into(), v.memory_total.saturating_sub(v.memory_used), v.memory_total),
		],
	};
	let peak = history
		.iter()
		.map(|s| s.memory_used)
		.max()
		.unwrap_or(v.memory_used);
	Now {
		pressure: v.pressure,
		num,
		unit: tr!(
			"widgets.cards_memory.of_2",
			unit = stencil_i18n::Arg::display(&unit),
			value = stencil_i18n::Arg::display(&(round(v.memory_total))),
		),
		cap: tr!(
			"widgets.cards_memory.available",
			value = stencil_i18n::Arg::display(&(size(v.memory_total.saturating_sub(v.memory_used)))),
		),
		level,
		keys,
		span: tr!(
			"widgets.cards_memory.last_s",
			value = stencil_i18n::Arg::display(&(history.len() * EVERY_S)),
		),
		peak: tr!("widgets.cards_memory.peak", value = stencil_i18n::Arg::display(&(size(peak)))),
		swap: if v.swap_total == 0 {
			tr!("widgets.cards_memory.not_in_use").into_owned()
		} else {
			tr!(
				"widgets.cards_memory.of",
				value1 = stencil_i18n::Arg::display(&(size(v.swap_used))),
				value2 = stencil_i18n::Arg::display(&(round(v.swap_total))),
			)
		},
	}
}

/// The bar's segments and legend for `p` of `total` installed.
fn parts(p: MemoryParts, total: u64) -> Vec<Key> {
	vec![
		key("app", tr!("widgets.cards_memory.app"), p.app, total),
		key("wired", tr!("widgets.cards_memory.wired"), p.wired, total),
		key("compressed", tr!("widgets.cards_memory.compressed"), p.compressed, total),
		key("cached", tr!("widgets.cards_memory.cached_files"), p.cached, total),
	]
}

/// A [`Key`] for `bytes` of `total`.
fn key(part: &'static str, label: std::borrow::Cow<'static, str>, bytes: u64, total: u64) -> Key {
	Key { part, label, value: size(bytes), share: permille(bytes, total) }
}

/// Paints the newest figures `now` (`old`: what was painted).
fn paint_now(ui: &mut Ui<Tern>, p: &Parts, old: Option<&Now>, now: &Now) {
	match now.pressure {
		Some(pressure) => {
			let (attr, word) = match pressure {
				Pressure::Normal => ("normal", tr!("widgets.cards_memory.normal")),
				Pressure::Elevated => ("elevated", tr!("widgets.cards_memory.elevated")),
				Pressure::Critical => ("critical", tr!("widgets.cards_memory.critical")),
			};
			ui.remove_attr(p.press, "hidden");
			ui.set_attr(p.press, "data-p", attr);
			ui.set_attr(
				p.press,
				"title",
				tr!(
					"widgets.cards_memory.memory_pressure",
					value = stencil_i18n::Arg::display(&(word.to_lowercase())),
				),
			);
			ui.set_text(p.word, &word);
		},
		None => ui.set_attr(p.press, "hidden", ""),
	}
	ui.set_text(p.num, &now.num);
	ui.set_text(p.unit, &now.unit);
	ui.set_text(p.cap, &now.cap);
	for node in [p.split, p.spark] {
		match now.level {
			Some(level) => ui.set_attr(node, "data-level", level),
			None => ui.remove_attr(node, "data-level"),
		}
	}
	if old.is_none_or(|o| o.keys != now.keys) {
		// Each segment spans the bar and shows only [--a, --b] (clip), so
		// shares move without relayout.
		let mut at = 0.0_f32;
		for (i, (&seg, &[entry, swatch, label, value])) in p.segs.iter().zip(&p.keys).enumerate() {
			match now.keys.get(i) {
				Some(k) if k.part != "free" => {
					ui.remove_attr(seg, "hidden");
					ui.set_attr(seg, "data-part", k.part);
					let end = (at + f32::from(k.share) / 1000.0).min(1.0);
					ui.style(seg).var("--a", at).var("--b", end);
					at = end;
				},
				_ => ui.set_attr(seg, "hidden", ""),
			}
			match now.keys.get(i) {
				Some(k) => {
					ui.remove_attr(entry, "hidden");
					ui.set_attr(swatch, "data-part", k.part);
					ui.set_text(label, &k.label);
					ui.set_text(value, &k.value);
				},
				None => ui.set_attr(entry, "hidden", ""),
			}
		}
	}
	ui.set_text(p.span, &now.span);
	ui.set_text(p.peak, &now.peak);
	ui.set_text(p.swap, &now.swap);
}

/// Paints the app rows.
fn paint_apps(ui: &mut Ui<Tern>, p: &Parts, apps: &Apps) {
	match apps {
		Apps::Off => ui.set_attr(p.apps, "hidden", ""),
		Apps::Waiting => {
			ui.remove_attr(p.apps, "hidden");
			ui.remove_attr(p.pending, "hidden");
			ui.set_text(p.procs, "");
			for row in &p.rows {
				ui.set_attr(row[0], "hidden", "");
			}
		},
		Apps::Top(list, procs) => {
			ui.remove_attr(p.apps, "hidden");
			ui.set_attr(p.pending, "hidden", "");
			ui.set_text(
				p.procs,
				&tr!("widgets.cards_memory.processes", procs = stencil_i18n::Arg::display(&procs),),
			);
			for (i, &[row, name, count, fill, value]) in p.rows.iter().enumerate() {
				let Some(app) = list.get(i) else {
					ui.set_attr(row, "hidden", "");
					continue;
				};
				ui.remove_attr(row, "hidden");
				ui.set_text(name, &app.name);
				ui.set_text(
					count,
					&if app.count > 1 {
						format!("×{}", app.count)
					} else {
						String::new()
					},
				);
				ui.set_text(value, &app.value);
				let pct = f32::from(app.share) / 10.0;
				ui.style(fill).var("--v", pct.max(4.0) / 100.0);
				let procs = if app.count == 1 {
					"process"
				} else {
					"processes"
				};
				ui.set_attr(
					row,
					"title",
					tr!(
						"widgets.cards_memory.in",
						value1 = stencil_i18n::Arg::display(&app.name),
						value2 = stencil_i18n::Arg::display(&app.value),
						value3 = stencil_i18n::Arg::display(&app.count),
						procs = stencil_i18n::Arg::display(&procs),
					),
				);
			}
		},
	}
}

/// Mounts the card's skeleton into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId) -> Parts {
	let h = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{tr!("widgets.cards_memory.memory")}</span>
			<span ref=press class="wgc-memory-press" hidden="">
				<span class="wgc-memory-dot" aria-hidden="true"/>
				<span ref=word/>
			</span>
		</div>
	);
	glyph_into(ui, h.ico, &Glyph::Icon(Builtin::Memory.icon()));
	let wait = ui!(ui, body => <div class="wgc-empty">{tr!("widgets.cards_memory.waiting_for_the_first_reading")}</div>).root;
	let r = ui!(ui, body =>
		<div class="wgc-memory-main" hidden="">
			<div class="wgc-hero">
				<span ref=num class="wgc-num"/>
				<span ref=unit class="wgc-unit"/>
				<span ref=cap class="wgc-cap"/>
			</div>
			<div ref=split class="wgc-memory-split">
				<div class="wgc-memory-bar" aria-hidden="true">
					<span ref=s0 class="wgc-memory-seg"/>
					<span ref=s1 class="wgc-memory-seg"/>
					<span ref=s2 class="wgc-memory-seg"/>
					<span ref=s3 class="wgc-memory-seg"/>
				</div>
				<div ref=keys class="wgc-memory-keys"/>
			</div>
			<div class="wgc-sec">
				<div class="wgc-sh"><span ref=span/><span ref=peak class="wgc-memory-peak"/></div>
				<svg ref=spark class="wgc-spark wgc-memory-spark" viewBox={format!("0 0 {} {}", SPARK.w, SPARK.h)} preserveAspectRatio="none" aria-hidden="true">
					<path ref=area fill="currentColor" fill-opacity="0.1" stroke="none"/>
					<path ref=line fill="none" stroke="currentColor" stroke-width="1.25" stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
				<div class="wgc-row">
					<span class="wgc-k">{tr!("widgets.cards_memory.swap_used")}</span>
					<span ref=swap class="wgc-v"/>
				</div>
			</div>
			<div ref=apps class="wgc-sec wgc-memory-apps">
				<div class="wgc-sh"><span>{tr!("widgets.cards_memory.top_apps")}</span><span ref=procs class="wgc-memory-procs"/></div>
				<div ref=pending class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_memory.reading_processes")}</span></div>
			</div>
			<div class="wgc-foot">
				<span class="wgc-hint">{tr!("widgets.cards_memory.updated_every_2_s")}</span>
				<button ref=open class="wgc-btn" title={tr!("widgets.cards_memory.open_a_task_manager_sorted_by_memory")}><i:activity/><span>{tr!("widgets.cards_memory.task_manager")}</span></button>
			</div>
		</div>
	);
	let keys = std::array::from_fn(|_| {
		let k = ui!(ui, r.keys =>
			<div class="wgc-memory-key">
				<span ref=swatch class="wgc-memory-swatch" aria-hidden="true"/>
				<span ref=label class="wgc-memory-label"/>
				<span ref=value class="wgc-memory-value"/>
			</div>
		);
		[k.root, k.swatch, k.label, k.value]
	});
	let rows = (0..TOP)
		.map(|_| {
			let row = ui!(ui, r.apps =>
				<div class="wgc-row wgc-memory-app" hidden="">
					<span ref=name class="wgc-memory-name"/>
					<span ref=count class="wgc-memory-count"/>
					<span class="wgc-memory-gauge" aria-hidden="true"><span ref=fill class="wgc-memory-fill"/></span>
					<span ref=value class="wgc-v"/>
				</div>
			);
			[row.root, row.name, row.count, row.fill, row.value]
		})
		.collect();
	if stencil_procs::SUPPORTED {
		ui.on(r.open, EventKind::Click, |app: &mut Tern, ev: &mut Event| {
			ev.stop();
			task_manager(app);
		});
	} else {
		ui.set_attr(r.open, "hidden", "");
	}
	Parts {
		press: h.press,
		word: h.word,
		wait,
		main: r.root,
		num: r.num,
		unit: r.unit,
		cap: r.cap,
		split: r.split,
		segs: [r.s0, r.s1, r.s2, r.s3],
		keys,
		span: r.span,
		peak: r.peak,
		spark: r.spark,
		area: r.area,
		line: r.line,
		swap: r.swap,
		apps: r.apps,
		procs: r.procs,
		pending: r.pending,
		rows,
	}
}

/// Closes the card and opens a task-manager block sorted by memory.
fn task_manager(app: &mut Tern) {
	super::close(app);
	let id = app.session.new_procs();
	app.session.sort_procs(id, Column::Memory);
	app.render();
}

/// The graph's line and area paths for `series` (0–1, oldest first), its
/// newest sample on the right edge, [`SPAN`] samples across. The scale
/// fits the samples with some air, at least [`SPARK_RANGE`] tall, so a
/// slow climb shows.
fn spark(series: &[f32]) -> (String, String) {
	let DSize { w, h } = SPARK;
	let n = series.len().min(SPAN);
	let shown = &series[series.len() - n..];
	let (lo, hi) = scale(shown);
	let points: Vec<_> = shown
		.iter()
		.enumerate()
		.map(|(i, &share)| {
			let x = stencil_kit::meter::at(SPAN - n + i, SPAN);
			let v = ((share - lo) / (hi - lo)).clamp(0.0, 1.0);
			let y = (1.0 + f64::from(v) * (h - 2.0)) / h;
			Some(DVec2::new(x, y))
		})
		.collect();
	stencil_kit::meter::paths(&points, w, h, h)
}

/// The graph's scale (lowest and highest share) for `shares`: theirs with
/// a little air, widened about their middle to [`SPARK_RANGE`] and kept in
/// 0–1.
fn scale(shares: &[f32]) -> (f32, f32) {
	let min = shares.iter().copied().fold(1.0_f32, f32::min);
	let max = shares.iter().copied().fold(0.0_f32, f32::max);
	if min > max {
		return (0.0, 1.0);
	}
	let (mut lo, mut hi) = (min - 0.02, max + 0.02);
	if hi - lo < SPARK_RANGE {
		let mid = f32::midpoint(lo, hi);
		(lo, hi) = (mid - SPARK_RANGE / 2.0, mid + SPARK_RANGE / 2.0);
	}
	if lo < 0.0 {
		(lo, hi) = (0.0, hi - lo);
	}
	if hi > 1.0 {
		(lo, hi) = ((lo - (hi - 1.0)).max(0.0), 1.0);
	}
	(lo, hi)
}

/// The [`TOP`] apps by memory among `procs`.
#[cfg(desktop)]
fn top(procs: &[Proc]) -> Apps {
	let mut by: HashMap<&str, (usize, u64)> = HashMap::new();
	for p in procs {
		let entry = by.entry(app_name(p)).or_default();
		entry.0 += 1;
		entry.1 += p.memory;
	}
	let mut apps: Vec<(&str, usize, u64)> = by.into_iter().map(|(n, (c, b))| (n, c, b)).collect();
	apps.sort_unstable_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));
	apps.truncate(TOP);
	Apps::Top(listed(&apps), procs.len())
}

/// The rows for `apps` (name, processes, bytes; biggest first), each
/// gauge a share of the biggest's.
fn listed(apps: &[(&str, usize, u64)]) -> Vec<App> {
	let most = apps.first().map_or(0, |a| a.2);
	apps
		.iter()
		.map(|&(name, count, bytes)| App {
			name: name.to_owned(),
			count,
			value: size(bytes),
			share: permille(bytes, most),
		})
		.collect()
}

/// What app process `p` belongs to: the outermost app bundle its
/// executable lies in (`Google Chrome` for every Chrome helper), else its
/// name.
#[cfg(desktop)]
fn app_name(p: &Proc) -> &str {
	p.exe
		.as_deref()
		.and_then(|exe| {
			exe.components()
				.find_map(|c| c.as_os_str().to_str()?.strip_suffix(".app"))
		})
		.filter(|name| !name.is_empty())
		.unwrap_or(&p.name)
}

/// The apps scenarios show (`widgets fixture`).
fn fixture() -> Apps {
	const MB: u64 = 1 << 20;
	let apps = [
		("Google Chrome", 31, 4 * GB + 620 * MB),
		("Xcode", 4, 2 * GB + 910 * MB),
		("rust-analyzer", 1, GB + 230 * MB),
		("Tern", 3, 860 * MB),
		("Slack", 6, 640 * MB),
	];
	Apps::Top(listed(&apps), 612)
}

/// `part` of `whole` (0 without a whole).
#[expect(clippy::cast_precision_loss, reason = "a share to draw")]
fn share(part: u64, whole: u64) -> f32 {
	if whole == 0 {
		0.0
	} else {
		part as f32 / whole as f32
	}
}

/// `part` of `whole` in tenths of a percent (0–1000).
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "clamped to 0–1000")]
fn permille(part: u64, whole: u64) -> u16 {
	(share(part, whole) * 1000.0).round().clamp(0.0, 1000.0) as u16
}

/// `bytes` as a number and its unit: GB to one decimal from 1 GB, whole
/// MB below (`25.9`, `GB`; `812`, `MB`).
#[expect(clippy::cast_precision_loss, reason = "sizes shown to one decimal")]
fn split(bytes: u64) -> (String, &'static str) {
	if bytes >= GB {
		(format!("{:.1}", bytes as f64 / GB as f64), "GB")
	} else {
		(format!("{}", bytes >> 20), "MB")
	}
}

/// `bytes` written out (`4.6 GB`, `860 MB`).
fn size(bytes: u64) -> String {
	let (num, unit) = split(bytes);
	format!("{num} {unit}")
}

/// `bytes` written out without a needless decimal (`36 GB`, `2.5 GB`).
fn round(bytes: u64) -> String {
	let text = size(bytes);
	match text.split_once(".0 ") {
		Some((whole, unit)) => format!("{whole} {unit}"),
		None => text,
	}
}

#[cfg(test)]
mod tests {
	use std::path::PathBuf;

	use super::{GB, app_name, round, size};

	#[test]
	fn memory_sizes_keep_one_decimal_from_a_gb_and_drop_a_whole_ones() {
		assert_eq!(size(25 * GB + GB * 9 / 10), "25.9 GB");
		assert_eq!(size(860 << 20), "860 MB");
		assert_eq!(round(36 * GB), "36 GB");
		assert_eq!(round(GB * 5 / 2), "2.5 GB");
	}

	#[test]
	fn memory_apps_sum_under_their_outermost_bundle() {
		let proc = |exe: Option<&str>, name: &str| stencil_procs::Proc {
			pid:        1,
			parent:     None,
			name:       name.to_owned(),
			exe:        exe.map(PathBuf::from),
			cwd:        None,
			cmd:        Vec::new(),
			user:       None,
			state:      stencil_procs::State::Running,
			cpu:        0.0,
			memory:     0,
			gpu:        None,
			gpu_memory: None,
			disk_read:  0,
			disk_write: 0,
			threads:    None,
			started:    0,
		};
		let helper = proc(
			Some(
				"/Applications/Google Chrome.app/Contents/Frameworks/Google Chrome \
				 Framework.framework/Helpers/Google Chrome Helper \
				 (Renderer).app/Contents/MacOS/Google Chrome Helper (Renderer)",
			),
			"Google Chrome Helper (Renderer)",
		);
		assert_eq!(app_name(&helper), "Google Chrome");
		assert_eq!(app_name(&proc(Some("/usr/bin/node"), "node")), "node");
		assert_eq!(app_name(&proc(None, "kernel_task")), "kernel_task");
	}
}
