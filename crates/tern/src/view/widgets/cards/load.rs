//! The Load average widget's card: what the three numbers in the bar mean on
//! the meters' host (the focused pane's: this machine or a remote one).
//!
//! A load average counts the work that wants a core (running, or ready and
//! waiting), so it only reads against the core count: the card scales
//! everything to it.
//!
//! - The head names the machine's cores; the hero is the last minute's load
//!   with its trend (the last minute against the last 15: rising, falling,
//!   steady), its share of every core busy, and one plain sentence saying what
//!   that means here (light, comfortable, busy, saturated, overloaded).
//! - A graph of the 1-minute load over the samples the bar keeps, under a
//!   dashed line where every core would be busy.
//! - The 1, 5 and 15-minute averages side by side, each a gauge that fills at
//!   the core count and warns past 70%, alarms past 100%.
//! - Right now: the processor's use, and the processes, threads and running
//!   threads the scheduler juggles where the OS tells them cheaply
//!   ([`stencil_procs::Tasks`]).
//! - The next step: Show processes opens a task-manager block sorted by CPU, to
//!   find what makes the load.
//!
//! Everything comes from the meters' samples (`Feeds::vitals`), which the
//! bar takes anyway; the card samples nothing itself. Where the OS keeps no
//! load average (Windows) it says so.

use std::fmt::Write as _;

use stencil_i18n::tr;
use stencil_math::{DSize, DVec2};
use stencil_procs::{Tasks, Vitals};
use stencil_tern_icons::Icon;
use stencil_ui::{
	EventKind, NodeId, Ui,
	css::{Length, Property},
	ui,
};

use super::{Card, glyph_into};
use crate::{
	view::widgets::{
		Tern,
		draw::{Glyph, SPAN},
		face::Cx,
	},
	widgets::Builtin,
};

/// The graph's box in px: the card's width less its padding, by its height.
const GRAPH: DSize = DSize::new(272.0, 44.0);

/// The share of every core busy past which a gauge warns.
const WARN: f64 = 0.7;
/// The share past which it alarms: more work than cores.
const BAD: f64 = 1.0;

/// The Load average widget's card.
pub fn card() -> Box<dyn Card> {
	Box::new(LoadCard::default())
}

/// What the card shows.
#[derive(Clone, Debug, Default, PartialEq)]
enum Model {
	/// No sample yet.
	#[default]
	Waiting,
	/// The OS keeps no load average.
	Unsupported,
	/// The load, and what goes with it.
	Ready(Ready),
}

/// The load and what goes with it.
#[derive(Clone, Debug, PartialEq)]
struct Ready {
	/// Logical CPUs (at least 1).
	cores:   usize,
	/// The 1, 5 and 15-minute averages now.
	load:    [f64; 3],
	/// The 1-minute average of each sample the bar keeps, oldest first.
	history: Vec<f64>,
	/// Seconds those samples span.
	span:    u64,
	/// CPU use now, 0–100.
	cpu:     f32,
	/// The scheduler's counts, where known.
	tasks:   Option<Tasks>,
}

impl Model {
	/// What the samples `history` (oldest first) say.
	fn of(history: &std::collections::VecDeque<Vitals>) -> Self {
		let Some(now) = history.back() else {
			return Self::Waiting;
		};
		let Some(load) = now.load else {
			return Self::Unsupported;
		};
		let history: Vec<f64> = history
			.iter()
			.filter_map(|v| v.load.map(|[one, ..]| one))
			.collect();
		let every = super::super::feeds::EVERY.as_secs();
		Self::Ready(Ready {
			cores: now.cores.max(1),
			load,
			span: history.len() as u64 * every,
			history,
			cpu: now.cpu,
			tasks: now.tasks,
		})
	}

	/// Which skeleton the model draws in.
	const fn shape(&self) -> Shape {
		match self {
			Self::Waiting | Self::Unsupported => Shape::Empty,
			Self::Ready(_) => Shape::Ready,
		}
	}
}

/// Which part of the card is mounted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
	/// A sentence: no sample yet, or no load average here.
	Empty,
	/// The whole card.
	Ready,
}

/// Where the load heads: the last minute against the last 15.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trend {
	/// Clearly above.
	Rising,
	/// Clearly below.
	Falling,
	/// Within a band of the 15-minute average.
	Steady,
}

impl Trend {
	/// The trend from the 1-minute average `one` against the 15-minute
	/// `fifteen` on `cores` cores: a difference counts past a tenth of the
	/// 15-minute load, or a fiftieth of the cores, or 0.05, whichever is
	/// most.
	const fn of(one: f64, fifteen: f64, cores: usize) -> Self {
		let band = (fifteen * 0.1).max(cores as f64 * 0.02).max(0.05);
		if one - fifteen > band {
			Self::Rising
		} else if fifteen - one > band {
			Self::Falling
		} else {
			Self::Steady
		}
	}

	/// Its word.
	fn word(self) -> std::borrow::Cow<'static, str> {
		match self {
			Self::Rising => tr!("widgets.cards_load.rising"),
			Self::Falling => tr!("widgets.cards_load.falling"),
			Self::Steady => tr!("widgets.cards_load.steady"),
		}
	}

	/// `data-trend`.
	const fn code(self) -> &'static str {
		match self {
			Self::Rising => "up",
			Self::Falling => "down",
			Self::Steady => "flat",
		}
	}
}

/// `data-level` for a share of every core busy.
const fn level(share: f64) -> Option<&'static str> {
	if share >= BAD {
		Some("bad")
	} else if share >= WARN {
		Some("warn")
	} else {
		None
	}
}

/// What `load` means on `cores` cores, in a word and a sentence.
fn verdict(load: f64, cores: usize) -> (std::borrow::Cow<'static, str>, String) {
	let share = load / cores as f64;
	if share < 0.25 {
		(
			tr!("widgets.cards_load.light"),
			tr!(
				"widgets.cards_load.most_of_the_cores_sit_idle",
				cores = stencil_i18n::Arg::display(&cores),
			),
		)
	} else if share < WARN {
		let busy = (load.round() as usize).max(1);
		(
			tr!("widgets.cards_load.comfortable"),
			tr!(
				"widgets.cards_load.work_for_about_of_cores_with_room_to_spare",
				busy = stencil_i18n::Arg::display(&busy),
				cores = stencil_i18n::Arg::display(&cores),
			),
		)
	} else if share < BAD {
		(
			tr!("widgets.cards_load.busy"),
			tr!("widgets.cards_load.work_for_nearly_every_core_little_headroom_left").into_owned(),
		)
	} else if share < 1.5 {
		(
			tr!("widgets.cards_load.saturated"),
			tr!("widgets.cards_load.more_work_than_cores_some_of_it_waits_its_turn").into_owned(),
		)
	} else {
		(
			tr!("widgets.cards_load.overloaded"),
			tr!(
				"widgets.cards_load.the_work_the_cores_can_run_everything_slows_down",
				share = format!("{:.1}", share),
			),
		)
	}
}

/// A load average as the card writes it: two decimals, fewer once it grows.
fn figure(load: f64) -> String {
	if load >= 100.0 {
		format!("{load:.0}")
	} else if load >= 10.0 {
		format!("{load:.1}")
	} else {
		format!("{load:.2}")
	}
}

/// `n` with thin groups of thousands: `3,412`.
fn grouped(n: u32) -> String {
	let digits = n.to_string();
	let mut out = String::with_capacity(digits.len() + digits.len() / 3);
	for (i, c) in digits.chars().enumerate() {
		if i > 0 && (digits.len() - i) % 3 == 0 {
			out.push(',');
		}
		out.push(c);
	}
	out
}

/// The graph of `history` (1-minute loads, oldest first, the newest on the
/// right edge, [`SPAN`] samples across) on `cores` cores: its line and area
/// paths, and the y (px) of the line where every core is busy. The scale
/// tops out a little above the cores or the busiest sample.
fn graph(history: &[f64], cores: usize) -> (String, String, f64) {
	let DSize { w, h } = GRAPH;
	let n = history.len().min(SPAN);
	let peak = history.iter().copied().fold(0.0, f64::max);
	let top = (cores as f64).max(peak) * 1.12;
	let y = |load: f64| (1.0 + (load / top).clamp(0.0, 1.0) * (h - 2.0)) / h;
	let points: Vec<_> = history[history.len() - n..]
		.iter()
		.enumerate()
		.map(|(i, &load)| Some(DVec2::new(stencil_kit::meter::at(SPAN - n + i, SPAN), y(load))))
		.collect();
	let (line, area) = stencil_kit::meter::paths(&points, w, h, h);
	(line, area, (1.0 - y(cores as f64)) * h)
}

/// The Load average widget's card.
#[derive(Default)]
struct LoadCard {
	/// What it read last.
	model:   Model,
	/// What it mounted, and what that shows.
	mounted: Option<Mounted>,
}

/// The skeleton mounted, and what it last showed.
struct Mounted {
	/// Which one.
	shape: Shape,
	/// The head's meta (the cores).
	meta:  NodeId,
	/// The sentence of an empty card.
	empty: Option<NodeId>,
	/// The whole card's parts.
	parts: Option<Parts>,
	/// The trend its icon shows.
	trend: Option<Trend>,
}

/// The whole card's parts.
struct Parts {
	/// The hero's 1-minute figure.
	num:      NodeId,
	/// The trend chip, its icon's slot and its word.
	trend:    NodeId,
	t_ico:    NodeId,
	t_word:   NodeId,
	/// The share of capacity beside the hero.
	cap:      NodeId,
	/// The sentence: its word, then the rest.
	say_w:    NodeId,
	say_t:    NodeId,
	/// The seconds the graph spans.
	span:     NodeId,
	/// The graph's box (`data-level`), its area and line paths, the dashed
	/// all-cores line and its label.
	graph:    NodeId,
	area:     NodeId,
	line:     NodeId,
	full:     NodeId,
	full_l:   NodeId,
	/// Where the gauges fill (the cores).
	fills_at: NodeId,
	/// Per average: its column, figure, fill and share.
	avgs:     [(NodeId, NodeId, NodeId, NodeId); 3],
	/// The processor's use.
	cpu:      NodeId,
	/// Per count (processes, threads, running): its row and value.
	counts:   [(NodeId, NodeId); 3],
}

impl Card for LoadCard {
	fn read(&mut self, cx: &Cx<'_>) -> bool {
		let model = Model::of(&cx.app.widgets.feeds.vitals);
		let changed = self.mounted.is_none() || model != self.model;
		self.model = model;
		changed
	}

	fn paint(&mut self, ui: &mut Ui<Tern>, body: NodeId) {
		let shape = self.model.shape();
		if self.mounted.as_ref().is_none_or(|m| m.shape != shape) {
			ui.clear_children(body);
			self.mounted = Some(mount(ui, body, shape));
		}
		let Some(m) = self.mounted.as_mut() else {
			return;
		};
		match &self.model {
			Model::Waiting => {
				ui.set_text(m.meta, "");
				if let Some(empty) = m.empty {
					ui.set_text(empty, &tr!("widgets.cards_load.taking_the_first_sample"));
				}
			},
			Model::Unsupported => {
				ui.set_text(m.meta, "");
				if let Some(empty) = m.empty {
					ui.set_text(
						empty,
						"This system keeps no load average. The CPU widget shows how busy the processor \
						 is.",
					);
				}
			},
			Model::Ready(r) => {
				if let Some(p) = &m.parts {
					let trend = Trend::of(r.load[0], r.load[2], r.cores);
					if m.trend != Some(trend) {
						ui.clear_children(p.t_ico);
						let icon = match trend {
							Trend::Steady => Icon::ArrowRight,
							Trend::Rising | Trend::Falling => Icon::ArrowDiag,
						};
						glyph_into(ui, p.t_ico, &Glyph::Icon(icon));
						m.trend = Some(trend);
					}
					fill(ui, m.meta, p, r, trend);
				}
			},
		}
	}
}

/// Mounts the card's skeleton for `shape` into `body`.
fn mount(ui: &mut Ui<Tern>, body: NodeId, shape: Shape) -> Mounted {
	let h = ui!(ui, body =>
		<div class="wgc-head">
			<span ref=ico class="wgc-ico" aria-hidden="true"/>
			<span class="wgc-title">{tr!("widgets.cards_load.load_average")}</span>
			<span ref=meta class="wgc-meta"/>
		</div>
	);
	glyph_into(ui, h.ico, &Glyph::Icon(Builtin::Load.icon()));
	if shape == Shape::Empty {
		let empty = ui!(ui, body => <div class="wgc-empty"/>).root;
		return Mounted { shape, meta: h.meta, empty: Some(empty), parts: None, trend: None };
	}
	let DSize { w, h: gh } = GRAPH;
	let viewbox = format!("0 0 {w} {gh}");
	let top = ui!(ui, body =>
		<div class="wgc-load-top">
			<div class="wgc-hero">
				<span ref=num class="wgc-num"/>
				<span ref=trend class="wgc-load-trend">
					<span ref=t_ico class="wgc-load-tico" aria-hidden="true"/>
					<span ref=t_word/>
				</span>
				<span ref=cap class="wgc-cap"/>
			</div>
			<p class="wgc-load-say"><span ref=say_w class="wgc-load-word"/>" "<span ref=say_t/></p>
		</div>
	);
	let g = ui!(ui, body =>
		<div class="wgc-sec wgc-load-hist">
			<div class="wgc-sh"><span>{tr!("widgets.cards_load.last_minute_s_load")}</span><span ref=span class="wgc-load-span"/></div>
			<div ref=graph class="wgc-load-graph">
				<svg class="wgc-spark" viewBox={viewbox} aria-hidden="true">
					<line ref=full class="wgc-load-full" x1="0" x2={format!("{w}")} y1="0" y2="0"
						stroke="currentColor" stroke-width="1" stroke-dasharray="2 3"/>
					<path ref=area class="wgc-load-area" fill="currentColor" fill-opacity="0.14" stroke="none"/>
					<path ref=line class="wgc-load-line" fill="none" stroke="currentColor" stroke-width="1.4"
						stroke-linecap="round" stroke-linejoin="round"/>
				</svg>
				<span ref=full_l class="wgc-load-fl">{tr!("widgets.cards_load.all_cores_busy")}</span>
			</div>
		</div>
	);
	let a = ui!(ui, body =>
		<div class="wgc-sec">
			<div class="wgc-sh"><span>{tr!("widgets.cards_load.averages")}</span><span ref=fills_at class="wgc-load-span"/></div>
			<div ref=cols class="wgc-load-avgs"/>
		</div>
	);
	let avgs = ["1 min", "5 min", "15 min"].map(|label| {
		let c = ui!(ui, a.cols =>
			<div class="wgc-load-avg">
				<span class="wgc-load-al">{label.to_owned()}</span>
				<span ref=num class="wgc-load-an"/>
				<span class="wgc-meter"><span ref=fill class="wgc-fill"/></span>
				<span ref=pct class="wgc-load-ap"/>
			</div>
		);
		(c.root, c.num, c.fill, c.pct)
	});
	let n = ui!(ui, body =>
		<div class="wgc-sec">
			<div class="wgc-sh"><span>{tr!("widgets.cards_load.right_now")}</span></div>
			<div class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_load.processor_in_use")}</span><span ref=cpu class="wgc-v"/></div>
			<div ref=pr class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_load.processes")}</span><span ref=pv class="wgc-v"/></div>
			<div ref=tr class="wgc-row"><span class="wgc-k">{tr!("widgets.cards_load.threads")}</span><span ref=tv class="wgc-v"/></div>
			<div ref=rr class="wgc-row" title={tr!("widgets.cards_load.threads_on_a_core_or_ready_for_one_this_instant")}><span class="wgc-k">{tr!("widgets.cards_load.running_or_ready")}</span><span ref=rv class="wgc-v"/></div>
		</div>
	);
	let f = ui!(ui, body =>
		<div class="wgc-foot">
			<span ref=every class="wgc-hint"/>
			<button ref=open class="wgc-btn" title={tr!("widgets.cards_load.open_a_task_manager_sorted_by_cpu")}>
				<i:activity/>"Show processes"
			</button>
		</div>
	);
	let every = super::super::feeds::EVERY.as_secs();
	ui.set_text(
		f.every,
		&tr!("widgets.cards_load.sampled_every_s", every = stencil_i18n::Arg::display(&every),),
	);
	ui.on(f.open, EventKind::Click, |app: &mut Tern, ev| {
		ev.stop();
		super::close(app);
		if !crate::view::procs::focused(app) {
			crate::view::procs::open(app);
		}
	});
	Mounted {
		shape,
		meta: h.meta,
		empty: None,
		parts: Some(Parts {
			num: top.num,
			trend: top.trend,
			t_ico: top.t_ico,
			t_word: top.t_word,
			cap: top.cap,
			say_w: top.say_w,
			say_t: top.say_t,
			span: g.span,
			graph: g.graph,
			area: g.area,
			line: g.line,
			full: g.full,
			full_l: g.full_l,
			fills_at: a.fills_at,
			avgs,
			cpu: n.cpu,
			counts: [(n.pr, n.pv), (n.tr, n.tv), (n.rr, n.rv)],
		}),
		trend: None,
	}
}

/// Shows `r` in the parts `p` (and the head's `meta`), its trend `trend`.
fn fill(ui: &mut Ui<Tern>, meta: NodeId, p: &Parts, r: &Ready, trend: Trend) {
	let cores = r.cores as f64;
	let share = |load: f64| load / cores;
	let set_level = |ui: &mut Ui<Tern>, node: NodeId, level: Option<&'static str>| match level {
		Some(level) => ui.set_attr(node, "data-level", level),
		None => ui.remove_attr(node, "data-level"),
	};

	let cores_text = if r.cores == 1 {
		tr!("widgets.cards_load.label_1_core").into_owned()
	} else {
		tr!("widgets.cards_load.cores", value = stencil_i18n::Arg::display(&r.cores))
	};
	ui.set_text(meta, &cores_text);

	let [one, _, fifteen] = r.load;
	ui.set_text(p.num, &figure(one));
	ui.set_attr(p.trend, "data-trend", trend.code());
	set_level(
		ui,
		p.trend,
		if trend == Trend::Rising {
			level(share(one))
		} else {
			None
		},
	);
	ui.set_text(p.t_word, &trend.word());
	let relation = match trend {
		Trend::Rising => tr!("widgets.cards_load.above"),
		Trend::Falling => tr!("widgets.cards_load.below"),
		Trend::Steady => tr!("widgets.cards_load.close_to"),
	};
	ui.set_attr(
		p.trend,
		"title",
		tr!(
			"widgets.cards_load.the_last_minute_averages_the_last_15_minutes",
			value1 = stencil_i18n::Arg::display(&(figure(one))),
			relation = stencil_i18n::Arg::display(&relation),
			value2 = stencil_i18n::Arg::display(&(figure(fifteen))),
		),
	);
	ui.set_text(
		p.cap,
		&tr!("widgets.cards_load.of_capacity", value = format!("{:.0}", share(one) * 100.0),),
	);
	let (word, sentence) = verdict(one, r.cores);
	ui.set_text(p.say_w, &word);
	ui.set_text(p.say_t, &sentence);

	ui.set_text(p.span, &tr!("widgets.cards_load.s", value = stencil_i18n::Arg::display(&r.span)));
	let (line, area, full) = graph(&r.history, r.cores);
	ui.set_attr(p.line, "d", line);
	ui.set_attr(p.area, "d", area);
	let y = format!("{:.1}", full.round() + 0.5);
	ui.set_attr(p.full, "y1", y.clone());
	ui.set_attr(p.full, "y2", y);
	// The label sits under the line near the top, over it lower down.
	let label = if full < 14.0 { full + 3.0 } else { full - 14.0 };
	ui.style(p.full_l)
		.set(Property::Top, Length::Px(label as f32));
	set_level(ui, p.graph, level(share(one)));

	ui.set_text(
		p.fills_at,
		&tr!("widgets.cards_load.full_at", value = stencil_i18n::Arg::display(&r.cores),),
	);
	for (&(col, num, bar, pct), load) in p.avgs.iter().zip(r.load) {
		let s = share(load);
		ui.set_text(num, &figure(load));
		#[expect(clippy::cast_possible_truncation, reason = "a share to draw")]
		ui.style(bar).var("--v", s.min(1.0) as f32);
		ui.set_text(pct, &format!("{:.0}%", s * 100.0));
		set_level(ui, col, level(s));
	}

	ui.set_text(p.cpu, &format!("{:.0}%", r.cpu.clamp(0.0, 100.0)));
	let counts = [
		r.tasks.and_then(|t| t.processes),
		r.tasks.map(|t| t.threads),
		r.tasks.and_then(|t| t.running),
	];
	for (i, (&(row, value), count)) in p.counts.iter().zip(counts).enumerate() {
		ui.toggle_class(row, "wgc-load-off", count.is_none());
		if let Some(n) = count {
			let mut text = grouped(n);
			// Running threads read against the cores they share.
			if i == 2 {
				let _ = write!(text, " of {}", r.cores);
			}
			ui.set_text(value, &text);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn load_trends_past_a_band_scaled_to_the_load_and_the_cores() {
		assert_eq!(Trend::of(3.21, 2.40, 12), Trend::Rising);
		assert_eq!(Trend::of(2.50, 2.40, 12), Trend::Steady, "within a 15-minute tenth");
		assert_eq!(Trend::of(0.30, 0.10, 64), Trend::Steady, "within a fiftieth of 64 cores");
		assert_eq!(Trend::of(1.0, 4.0, 8), Trend::Falling);
		assert_eq!(grouped(3_412), "3,412");
		assert_eq!(grouped(999), "999");
		assert_eq!(grouped(1_234_567), "1,234,567");
		assert_eq!(figure(3.214), "3.21");
		assert_eq!(figure(12.34), "12.3");
	}
}
