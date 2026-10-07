//! The Performance panel.
//!
//! ```text
//! ┌ toolbar: ● record  ⌫ clear │ ▶ trace  ~/…/trace.json  ⌕ ↗ ── status ┐
//! │ 60 fps  4.2 ms/frame  3 over budget         33 ms ┐                  │
//! │ ▁▂▁▃█▁▁▂▁▁▁ stacked bars (last 240 frames)  16.7 ┄┤  legend          │
//! │ monitor: frame rate · CPU · restyles · layouts · nodes · animating    │
//! │ summary (after a recording): phases p50/p95/max · why · worst frames  │
//! │ frames table (virtualized)                                            │
//! └───────────────────────────────────────────────────────────────────────┘
//! ```
//!
//! The chart and the sparklines are painters: one element each, redrawn
//! from shared data without touching the DOM. ⌘E starts and stops a
//! recording, ⇧⌘E clears.

use std::{cell::RefCell, rc::Rc};

use stencil_kit::{RowPool, RowView};
use stencil_ui::{
	Event, EventKind, Key, NodeId, PaintCx, Painter, Tag, Ui, VarColor,
	color::Rgba,
	gfx::{Dash, Paint, Radii, Rect},
	ui,
};

use super::{BUDGET, CHART, MONITOR, Metric, Phase, Request, Why, count};
use crate::{
	FrameStats,
	link::{Request as Top, Tab},
	view::{Devtools, Effect, Hosts},
};

/// Height of a frames-table row, in px.
const ROW: f32 = 20.0;
/// Chart scales in ms: the first one above the tallest bar wins.
const SCALES: [f64; 7] = [33.4, 50.0, 100.0, 200.0, 500.0, 1000.0, 5000.0];
/// The chart's colors, in [`Phase::ALL`] order.
const PHASE_VARS: [&str; 7] = [
	"--perf-input",
	"--perf-tick",
	"--perf-style",
	"--perf-layout",
	"--perf-paint",
	"--perf-render",
	"--perf-gpu",
];
/// Where Perfetto's trace viewer lives.
const PERFETTO: &str = "https://ui.perfetto.dev";

/// What the chart painter draws.
#[derive(Default)]
struct Chart {
	/// Each frame's phases, oldest first.
	bars:   Vec<[f32; 7]>,
	/// Ms at the chart's top.
	scale:  f32,
	/// Phase colors.
	colors: [VarColor; 7],
	/// The budget line's color.
	budget: VarColor,
}

/// What one sparkline painter draws.
#[derive(Default)]
struct Spark {
	/// Samples, oldest first.
	values: Vec<f32>,
	/// The value at the top (at least the largest sample).
	top:    f32,
	/// The line's color.
	color:  VarColor,
}

/// One performance-monitor card.
struct Card {
	/// The current value.
	value: NodeId,
	/// The sparkline element.
	spark: NodeId,
	/// Its data.
	data:  Rc<RefCell<Spark>>,
}

/// A frames-table row's cells and what they show.
pub struct Cells {
	/// The cells, one per column.
	spans:    [NodeId; 12],
	/// The row shown, with the recording it came from.
	shown:    Option<(usize, u64)>,
	/// It shows as selected.
	selected: bool,
}

/// Fills frames-table rows.
struct Rows<'a> {
	/// The recording.
	frames:   &'a [FrameStats],
	/// Which recording it is.
	take:     u64,
	/// The selected frame.
	selected: Option<usize>,
}

impl RowView<Devtools> for Rows<'_> {
	type Slot = Cells;

	fn create(&mut self, ui: &mut Ui<Devtools>, node: NodeId) -> Cells {
		ui.add_class(node, "perf-row");
		ui.set_attr(node, "role", "row");
		let cells = std::array::from_fn(|_| {
			let cell = el(ui, node, Tag::Span, "perf-c");
			ui.set_attr(cell, "role", "gridcell");
			cell
		});
		Cells { spans: cells, shown: None, selected: false }
	}

	fn fill(&mut self, ui: &mut Ui<Devtools>, node: NodeId, slot: &mut Cells, row: usize) {
		let selected = self.selected == Some(row);
		if slot.selected != selected {
			slot.selected = selected;
			ui.toggle_class(node, "on", selected);
			ui.set_attr(node, "aria-selected", if selected { "true" } else { "false" });
		}
		if slot.shown == Some((row, self.take)) {
			return;
		}
		slot.shown = Some((row, self.take));
		let Some(f) = self.frames.get(row) else {
			return;
		};
		let start = self.frames.first().map_or(0.0, |f| f.at);
		let total = super::cost(f);
		ui.toggle_class(node, "over", total > BUDGET);
		let texts = [
			(row + 1).to_string(),
			format!("{:.3} s", (f.at - start) / 1000.0),
			ms(total),
			ms(f.input),
			ms(Phase::Tick.of(f)),
			ms(f.style),
			ms(f.layout),
			ms(f.paint),
			ms(f.render),
			f.gpu.map_or_else(|| "—".to_owned(), ms),
			format!("{} / {}", count(f.restyled), count(f.laid_out)),
			Why::label(f),
		];
		for (cell, text) in slot.spans.iter().zip(texts) {
			ui.set_text(*cell, &text);
		}
	}
}

/// The recorded frames' table.
struct Frames {
	/// The table section.
	root:     NodeId,
	/// The pooled rows.
	pool:     RowPool<Cells>,
	/// The selected frame.
	selected: Option<usize>,
	/// Which recording the table shows (bumped per recording).
	take:     u64,
	/// The recording's length when last shown.
	len:      usize,
	/// The recording shown: its length and first frame's time.
	shown:    Option<(usize, u64)>,
}

/// The summary section's elements.
struct SummaryView {
	/// The section.
	root:   NodeId,
	/// The totals line.
	totals: NodeId,
	/// p50 / p95 / max cells: the total first, then each phase.
	stats:  Vec<[NodeId; 3]>,
	/// Why-chips' counts: input, animation, tick, wake, other.
	why:    [NodeId; 5],
	/// The worst frames' list.
	worst:  NodeId,
}

/// The mounted Performance panel.
pub struct Panel {
	/// Its root element.
	pub root:    NodeId,
	/// The record button.
	record:      NodeId,
	/// The trace button.
	trace:       NodeId,
	/// The trace button's label.
	trace_label: NodeId,
	/// The saved trace's line.
	saved:       NodeId,
	/// Its path.
	saved_path:  NodeId,
	/// Its size.
	saved_size:  NodeId,
	/// The trace's error line.
	error:       NodeId,
	/// The toolbar's status.
	status:      NodeId,
	/// Headline numbers: FPS, ms per frame, over budget.
	head:        [NodeId; 3],
	/// The chart element.
	chart:       NodeId,
	/// Its data.
	chart_data:  Rc<RefCell<Chart>>,
	/// The scale's top label.
	axis_top:    NodeId,
	/// The budget line's label.
	axis_budget: NodeId,
	/// Each phase's latest ms in the legend.
	legend:      Vec<NodeId>,
	/// Performance-monitor cards.
	cards:       Vec<Card>,
	/// The recording's summary.
	summary:     SummaryView,
	/// The recorded frames.
	frames:      Frames,
	/// The model version last rendered.
	seen:        u64,
	/// The trace path the saved line shows.
	saved_shown: Option<std::path::PathBuf>,
}

impl Panel {
	/// Mounts the panel into its host.
	pub fn mount(ui: &mut Ui<Devtools>, hosts: &Hosts) -> Self {
		let host = hosts.panel(Tab::Performance);
		let r = ui!(ui, host =>
			<div class="dt-perf">
				<div class="dt-toolbar perf-bar" role="toolbar" aria-label="Performance">
					<button ref=record class="dt-tool perf-rec" title="Record  ⌘E" aria-label="Record"
						aria-pressed="false"
						on:click={|dt: &mut Devtools, _| toggle_recording(dt)}><i:record/></button>
					<button class="dt-tool" title="Clear  ⇧⌘E" aria-label="Clear"
						on:click={|dt: &mut Devtools, _| dt.send(Top::Perf(Request::Clear))}><i:trash/></button>
					<span class="dt-sep" aria-hidden="true"/>
					<button ref=trace class="perf-trace" aria-pressed="false"
						title="Record a Perfetto trace of every thread of the process"
						on:click={|dt: &mut Devtools, _| {
							let on = dt.model().perf.trace.recording.is_none();
							dt.send(Top::Perf(Request::Trace(on)));
						}}><i:activity/><span ref=trace_label>"Start trace"</span></button>
					<span ref=saved class="perf-saved" hidden="true">
						<span ref=saved_path class="perf-path"/>
						<span ref=saved_size class="perf-size"/>
						<button class="dt-tool sm" title="Reveal trace in Finder" aria-label="Reveal trace in Finder"
							on:click={|dt: &mut Devtools, _| reveal(dt)}><i:folder-open/></button>
						<button class="dt-tool sm" title="Open ui.perfetto.dev" aria-label="Open ui.perfetto.dev"
							on:click={|dt: &mut Devtools, _| dt.effect(Effect::Open(PERFETTO.to_owned()))}><i:globe/></button>
					</span>
					<span ref=error class="perf-error" hidden="true"/>
					<span class="dt-fill"/>
					<span ref=status class="perf-status" role="status"/>
				</div>
				<div class="perf-body">
					<section class="perf-live" aria-label="Frames">
						<div class="perf-head">
							<span class="perf-big"><b ref=fps>"0"</b>" fps"</span>
							<span class="perf-big"><b ref=frame_ms>"0"</b>" ms / frame"</span>
							<span class="perf-big"><b ref=dropped>"0"</b>" over budget"</span>
							<span class="dt-fill"/>
							<div ref=legend class="perf-legend"/>
						</div>
						<div class="perf-plot">
							<div ref=chart class="perf-chart" role="img"
								aria-label="Frame times of the last 240 frames, stacked by phase"/>
							<span ref=axis_top class="perf-axis top">"33 ms"</span>
							<span ref=axis_budget class="perf-axis budget">"16.7"</span>
						</div>
					</section>
					<section ref=monitor class="perf-monitor" aria-label="Performance monitor"/>
					<section ref=summary class="perf-summary" aria-label="Recording summary" hidden="true">
						<div ref=totals class="perf-totals"/>
						<div class="perf-cols">
							<div ref=stats class="perf-stats" role="grid" aria-label="Phases">
								<div class="perf-sr head" role="row">
									<span role="columnheader">"Phase"</span>
									<span role="columnheader">"p50"</span>
									<span role="columnheader">"p95"</span>
									<span role="columnheader">"max"</span>
								</div>
							</div>
							<div class="perf-side">
								<h3 class="perf-h">"Why frames ran"</h3>
								<div ref=why class="perf-why"/>
								<h3 class="perf-h">"Slowest frames"</h3>
								<div ref=worst class="perf-worst" role="list"/>
							</div>
						</div>
					</section>
					<section ref=frames class="perf-frames" aria-label="Recorded frames" hidden="true">
						<div class="perf-row head" role="row">
							<span class="perf-c" role="columnheader">"#"</span>
							<span class="perf-c" role="columnheader">"At"</span>
							<span class="perf-c" role="columnheader">"Total"</span>
							<span class="perf-c" role="columnheader">"Input"</span>
							<span class="perf-c" role="columnheader">"Tick"</span>
							<span class="perf-c" role="columnheader">"Style"</span>
							<span class="perf-c" role="columnheader">"Layout"</span>
							<span class="perf-c" role="columnheader">"Paint"</span>
							<span class="perf-c" role="columnheader">"Render"</span>
							<span class="perf-c" role="columnheader">"GPU"</span>
							<span class="perf-c" role="columnheader">"Restyled / laid out"</span>
							<span class="perf-c" role="columnheader">"Why"</span>
						</div>
						<div ref=scroller class="perf-scroll" role="grid" aria-label="Frames" tabindex="0"/>
					</section>
				</div>
			</div>
		);
		let root = r.root;
		ui.on(root, EventKind::KeyDown, |dt: &mut Devtools, ev| key(dt, ev));

		let chart_data = Rc::new(RefCell::new(Chart { scale: 33.4, ..Chart::default() }));
		ui.set_painter(r.chart, Some(chart_painter(Rc::clone(&chart_data))));
		let legend = Phase::ALL
			.iter()
			.map(|phase| {
				let item = el(ui, r.legend, Tag::Span, "perf-key");
				ui.set_attr(item, "data-phase", phase.key());
				el(ui, item, Tag::Span, "perf-sw");
				text(ui, item, "perf-kl", phase.label());
				text(ui, item, "perf-kv", "0")
			})
			.collect();
		let cards = Metric::ALL
			.iter()
			.map(|metric| {
				let card = el(ui, r.monitor, Tag::Div, "perf-m");
				ui.set_attr(card, "data-m", metric.key());
				let top = el(ui, card, Tag::Div, "perf-mt");
				el(ui, top, Tag::Span, "perf-sw");
				text(ui, top, "perf-ml", metric.label());
				let value = text(ui, top, "perf-mv", "—");
				let spark = el(ui, card, Tag::Div, "perf-spark");
				ui.set_attr(spark, "role", "img");
				ui.set_attr(spark, "aria-label", format!("{} over the last 30 s", metric.label()));
				let data = Rc::new(RefCell::new(Spark::default()));
				ui.set_painter(spark, Some(spark_painter(Rc::clone(&data))));
				Card { value, spark, data }
			})
			.collect();
		let mut stats = Vec::new();
		for (i, label) in std::iter::once("Total")
			.chain(Phase::ALL.iter().map(|p| p.label()))
			.enumerate()
		{
			let row = el(ui, r.stats, Tag::Div, "perf-sr");
			ui.set_attr(row, "role", "row");
			let name = el(ui, row, Tag::Span, "perf-sn");
			ui.set_attr(name, "role", "rowheader");
			if i > 0 {
				ui.set_attr(row, "data-phase", Phase::ALL[i - 1].key());
				el(ui, name, Tag::Span, "perf-sw");
			}
			ui.append_text(name, label);
			let cells = std::array::from_fn(|_| {
				let cell = el(ui, row, Tag::Span, "perf-sv");
				ui.set_attr(cell, "role", "gridcell");
				cell
			});
			stats.push(cells);
		}
		let why = ["Input", "Animation", "Tick", "Wake", "Other"].map(|label| {
			let chip = el(ui, r.why, Tag::Span, "perf-chip");
			ui.append_text(chip, label);
			text(ui, chip, "perf-chip-n", "0")
		});
		let pool = RowPool::new(ui, r.scroller, ROW, 4);
		ui.on(r.scroller, EventKind::Scroll, |dt: &mut Devtools, _| sync_rows(dt, false));
		ui.on(r.scroller, EventKind::Click, |dt: &mut Devtools, ev| {
			let row = dt.panels.perf.frames.pool.row_at(&dt.ui, ev.target);
			if let Some(row) = row {
				select_frame(dt, row, false);
			}
		});
		Self {
			root,
			record: r.record,
			trace: r.trace,
			trace_label: r.trace_label,
			saved: r.saved,
			saved_path: r.saved_path,
			saved_size: r.saved_size,
			error: r.error,
			status: r.status,
			head: [r.fps, r.frame_ms, r.dropped],
			chart: r.chart,
			chart_data,
			axis_top: r.axis_top,
			axis_budget: r.axis_budget,
			legend,
			cards,
			summary: SummaryView { root: r.summary, totals: r.totals, stats, why, worst: r.worst },
			frames: Frames { root: r.frames, pool, selected: None, take: 0, len: 0, shown: None },
			seen: u64::MAX,
			saved_shown: None,
		}
	}

	/// Renders what the agent published.
	pub fn render(dt: &mut Devtools) {
		if dt.view().tab != Tab::Performance {
			return;
		}
		let version = dt.model().perf.version;
		if dt.panels.perf.seen == version {
			return;
		}
		dt.panels.perf.seen = version;
		let Devtools { ui, panels, link, .. } = dt;
		let link = link.borrow();
		let model = &link.model.perf;
		let p = &mut panels.perf;
		let take = p.frames.take;
		p.toolbar(ui, model);
		p.live(ui, model);
		p.monitor(ui, model);
		p.summary(ui, model);
		let refill = p.frames.take != take;
		drop(link);
		sync_rows(dt, refill);
	}

	/// The toolbar: recording and trace state.
	fn toolbar(&mut self, ui: &mut Ui<Devtools>, model: &super::Model) {
		let recording = model.recording.is_some();
		ui.toggle_class(self.record, "on", recording);
		ui.set_attr(self.record, "aria-pressed", if recording { "true" } else { "false" });
		let status = match model.recording {
			Some(n) => format!("Recording · {} frames", count(n)),
			None => String::new(),
		};
		ui.set_text(self.status, &status);
		ui.toggle_class(self.status, "on", recording);
		let tracing = model.trace.recording.is_some();
		ui.toggle_class(self.trace, "on", tracing);
		ui.set_attr(self.trace, "aria-pressed", if tracing { "true" } else { "false" });
		ui.set_text(self.trace_label, if tracing { "Stop trace" } else { "Start trace" });
		let saved = model.trace.saved.as_ref().filter(|_| !tracing);
		set_hidden(ui, self.saved, saved.is_none());
		if let Some(saved) = saved
			&& self.saved_shown.as_ref() != Some(&saved.path)
		{
			self.saved_shown = Some(saved.path.clone());
			let name = saved
				.path
				.file_name()
				.map_or_else(|| saved.path.display().to_string(), |n| n.to_string_lossy().into_owned());
			ui.set_text(self.saved_path, &name);
			ui.set_attr(self.saved_path, "title", saved.path.display().to_string());
			let size = format!("{} · {} events", bytes(saved.bytes), count(saved.events));
			ui.set_text(self.saved_size, &size);
		}
		let error = model.trace.error.as_deref();
		set_hidden(ui, self.error, error.is_none());
		ui.set_text(self.error, error.unwrap_or(""));
	}

	/// The headline numbers, the chart and the legend.
	fn live(&self, ui: &mut Ui<Devtools>, model: &super::Model) {
		ui.set_text(self.head[0], &format!("{:.0}", model.fps));
		ui.set_text(self.head[1], &ms(model.frame_ms));
		ui.set_text(self.head[2], &count(model.dropped));
		ui.toggle_class(self.head[2], "bad", model.dropped > 0);
		let tallest = model
			.chart
			.iter()
			.map(|bar| bar.iter().map(|v| f64::from(*v)).sum::<f64>())
			.fold(0.0, f64::max);
		let scale = SCALES
			.iter()
			.copied()
			.find(|s| *s >= tallest)
			.unwrap_or(SCALES[SCALES.len() - 1]);
		{
			let mut chart = self.chart_data.borrow_mut();
			chart.bars.clear();
			chart.bars.extend_from_slice(&model.chart);
			#[expect(clippy::cast_possible_truncation, reason = "a scale needs no f64 precision")]
			let scale = scale as f32;
			chart.scale = scale;
		}
		ui.mark_paint(self.chart);
		ui.set_text(self.axis_top, &format!("{scale:.0} ms"));
		let budget = (1.0 - BUDGET / scale) * 100.0;
		ui.set_style(self.axis_budget, format!("top:{budget:.2}%").as_str());
		let last = model.chart.last().copied().unwrap_or_default();
		for (node, v) in self.legend.iter().zip(last) {
			ui.set_text(*node, &ms(f64::from(v)));
		}
	}

	/// The performance monitor's cards.
	fn monitor(&self, ui: &mut Ui<Devtools>, model: &super::Model) {
		for ((card, metric), series) in self.cards.iter().zip(Metric::ALL).zip(&model.monitor) {
			let value = series
				.last()
				.map_or_else(|| "—".to_owned(), |v| metric.format(*v));
			ui.set_text(card.value, &value);
			{
				let mut spark = card.data.borrow_mut();
				spark.values.clear();
				spark.values.extend_from_slice(series);
				let floor = if metric == Metric::Fps { 60.0 } else { 1.0 };
				spark.top = series.iter().copied().fold(floor, f32::max) * 1.15;
			}
			ui.mark_paint(card.spark);
		}
	}

	/// The recording's summary and the frames table's length.
	fn summary(&mut self, ui: &mut Ui<Devtools>, model: &super::Model) {
		let s = &self.summary;
		let Some(summary) = model.summary.as_ref() else {
			set_hidden(ui, s.root, true);
			set_hidden(ui, self.frames.root, true);
			if self.frames.shown.take().is_some() {
				ui.clear_children(s.worst);
				self.frames.len = 0;
				self.frames.selected = None;
				self.frames.pool.set_len(ui, 0);
			}
			return;
		};
		set_hidden(ui, s.root, false);
		set_hidden(ui, self.frames.root, model.recorded.is_empty());
		let mut totals = format!(
			"{} frames · {:.2} s · {:.1} fps · {} over budget · {} restyled · {} laid out",
			count(summary.frames),
			summary.span / 1000.0,
			summary.fps,
			count(summary.dropped),
			count(summary.restyled),
			count(summary.laid_out),
		);
		if summary.truncated {
			totals.push_str(" · stopped keeping frames at the cap");
		}
		ui.set_text(s.totals, &totals);
		for (cells, stat) in s
			.stats
			.iter()
			.zip(std::iter::once(&summary.total).chain(&summary.phases))
		{
			for (cell, v) in cells.iter().zip([stat.p50, stat.p95, stat.max]) {
				ui.set_text(*cell, &ms(v));
			}
			ui.toggle_class(cells[1], "bad", stat.p95 > BUDGET);
		}
		let why = summary.why;
		for (node, n) in s
			.why
			.iter()
			.zip([why.input, why.animation, why.tick, why.wake, why.other])
		{
			ui.set_text(*node, &count(n));
		}
		let worst = s.worst;
		let first = model.recorded.first().map_or(0.0, |f| f.at);
		let shown = Some((model.recorded.len(), first.to_bits()));
		if self.frames.shown != shown {
			self.frames.shown = shown;
			ui.clear_children(worst);
			for &i in &summary.worst {
				let Some(f) = model.recorded.get(i) else {
					continue;
				};
				let item = el(ui, worst, Tag::Button, "perf-w");
				ui.set_attr(item, "role", "listitem");
				ui.set_attr(item, "data-frame", i.to_string());
				let label = format!(
					"Frame {} at {:.3} s: {} ms ({})",
					i + 1,
					(f.at - first) / 1000.0,
					ms(super::cost(f)),
					Why::label(f),
				);
				ui.set_attr(item, "aria-label", label.clone());
				ui.set_attr(item, "title", label);
				text(ui, item, "perf-wn", &format!("#{}", i + 1));
				let bar = el(ui, item, Tag::Span, "perf-wb");
				let width = (super::cost(f) / summary.total.max.max(0.001) * 100.0).clamp(2.0, 100.0);
				ui.set_style(bar, format!("width:{width:.1}%").as_str());
				text(ui, item, "perf-wv", &format!("{} ms", ms(super::cost(f))));
				ui.on(item, EventKind::Click, move |dt: &mut Devtools, _| select_frame(dt, i, true));
			}
			self.frames.take += 1;
			self.frames.len = model.recorded.len();
			self.frames.selected = None;
			self.frames.pool.set_len(ui, model.recorded.len());
		}
	}
}

/// Starts or stops the recording (the record button, ⌘E).
fn toggle_recording(dt: &mut Devtools) {
	let on = dt.model().perf.recording.is_none();
	dt.send(Top::Perf(Request::Record(on)));
}

/// Reveals the saved trace in Finder / Explorer.
fn reveal(dt: &mut Devtools) {
	let path = dt.model().perf.trace.saved.as_ref().map(|s| s.path.clone());
	if let Some(path) = path {
		dt.effect(Effect::Reveal(path));
	}
}

/// The panel's keys: ⌘E records, ⇧⌘E clears, ↑↓ move through frames.
fn key(dt: &mut Devtools, ev: &mut Event) {
	let Some(key) = ev.key.clone() else {
		return;
	};
	let cmd = if cfg!(target_os = "macos") {
		ev.mods.meta
	} else {
		ev.mods.ctrl
	};
	let handled = match key {
		Key::Char(c) if cmd && c.eq_ignore_ascii_case(&'e') => {
			if ev.mods.shift {
				dt.send(Top::Perf(Request::Clear));
			} else {
				toggle_recording(dt);
			}
			true
		},
		Key::Down | Key::Up if dt.ui.closest(ev.target, ".perf-scroll").is_some() => {
			let len = dt.panels.perf.frames.len;
			let at = dt.panels.perf.frames.selected;
			let next = match (key, at) {
				(_, None) => 0,
				(Key::Down, Some(i)) => (i + 1).min(len.saturating_sub(1)),
				(_, Some(i)) => i.saturating_sub(1),
			};
			if len > 0 {
				select_frame(dt, next, true);
			}
			true
		},
		_ => false,
	};
	if handled {
		ev.prevent();
		ev.stop();
	}
}

/// Selects recorded frame `row`, scrolling it into view when `scroll`.
fn select_frame(dt: &mut Devtools, row: usize, scroll: bool) {
	dt.panels.perf.frames.selected = Some(row);
	if scroll {
		let Devtools { ui, panels, .. } = dt;
		panels.perf.frames.pool.scroll_to(ui, row, true);
	}
	sync_rows(dt, true);
}

/// Brings the frames table's rows up to date with its scroll offset.
fn sync_rows(dt: &mut Devtools, all: bool) {
	let Devtools { ui, panels, link, .. } = dt;
	let link = link.borrow();
	let frames = &mut panels.perf.frames;
	let mut rows = Rows {
		frames:   &link.model.perf.recorded,
		take:     frames.take,
		selected: frames.selected,
	};
	frames.pool.sync(ui, &mut rows, all);
}

/// The chart's painter: stacked bars right-aligned (newest at the right),
/// the 60 Hz budget as a dashed line.
fn chart_painter(data: Rc<RefCell<Chart>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let mut chart = data.borrow_mut();
		let chart = &mut *chart;
		for (color, var) in chart.colors.iter_mut().zip(PHASE_VARS) {
			color.sync(cx.style, var);
		}
		chart.budget.sync(cx.style, "--perf-budget");
		let r = cx.content;
		if r.w <= 0.0 || r.h <= 0.0 || chart.scale <= 0.0 {
			return;
		}
		#[expect(clippy::cast_precision_loss, reason = "the chart holds 240 bars")]
		let slot = r.w / CHART as f32;
		let gap = if slot >= 3.0 { 1.0 } else { 0.0 };
		let px = r.h / chart.scale;
		let fallback = Rgba::new(0.5, 0.5, 0.5, 1.0);
		let paints: [Paint; 7] = std::array::from_fn(|i| Paint::Solid(chart.colors[i].get(fallback)));
		#[expect(clippy::cast_precision_loss, reason = "the chart holds 240 bars")]
		let x0 = (chart.bars.len() as f32).mul_add(-slot, r.right());
		for (i, bar) in chart.bars.iter().enumerate() {
			#[expect(clippy::cast_precision_loss, reason = "the chart holds 240 bars")]
			let x = (i as f32).mul_add(slot, x0);
			let mut y = r.bottom();
			for (v, paint) in bar.iter().zip(&paints) {
				let h = (v * px).min(y - r.y);
				if h <= 0.0 {
					continue;
				}
				cx.scene
					.fill(Rect::new(x, y - h, (slot - gap).max(0.5), h), Radii::all(0.0), paint);
				y -= h;
			}
		}
		#[expect(clippy::cast_possible_truncation, reason = "a ms value needs no f64 precision")]
		let y = (BUDGET as f32).mul_add(-px, r.bottom()).round() + 0.5;
		let dash = Dash { pattern: vec![3.0, 3.0], offset: 0.0 };
		let paint = Paint::Solid(chart.budget.get(fallback));
		cx.scene
			.stroke(&[[r.x, y], [r.right(), y]], 1.0, &paint, Some(dash), false);
	})
}

/// A sparkline's painter: the samples as a line, newest at the right edge.
fn spark_painter(data: Rc<RefCell<Spark>>) -> Painter {
	Rc::new(move |cx: &mut PaintCx<'_>| {
		let mut spark = data.borrow_mut();
		spark.color.sync(cx.style, "--perf-line");
		let r = cx.content;
		if spark.values.len() < 2 || r.w <= 0.0 || r.h <= 0.0 || spark.top <= 0.0 {
			return;
		}
		#[expect(clippy::cast_precision_loss, reason = "a series holds 120 samples")]
		let step = r.w / (MONITOR - 1) as f32;
		#[expect(clippy::cast_precision_loss, reason = "a series holds 120 samples")]
		let x0 = ((spark.values.len() - 1) as f32).mul_add(-step, r.right());
		let inner = r.h - 2.0;
		let points: Vec<[f32; 2]> = spark
			.values
			.iter()
			.enumerate()
			.map(|(i, v)| {
				#[expect(clippy::cast_precision_loss, reason = "a series holds 120 samples")]
				let x = (i as f32).mul_add(step, x0);
				[x, r.bottom() - 1.0 - (v / spark.top).clamp(0.0, 1.0) * inner]
			})
			.collect();
		let color = spark.color.get(Rgba::new(0.2, 0.5, 1.0, 1.0));
		let area = Paint::Solid(color.with_alpha(color.a() * 0.12));
		for pair in points.windows(2) {
			let (a, b) = (pair[0], pair[1]);
			let top = a[1].min(b[1]);
			cx.scene
				.fill(Rect::new(a[0], top, b[0] - a[0], r.bottom() - top), Radii::all(0.0), &area);
		}
		cx.scene
			.stroke(&points, 1.25, &Paint::Solid(color), None, false);
	})
}

/// A `tag.class` element appended to `parent`.
pub(crate) fn el(ui: &mut Ui<Devtools>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let node = ui.create(tag);
	if !class.is_empty() {
		ui.add_class(node, class);
	}
	ui.append(parent, node);
	node
}

/// A `span.class` holding `text`, appended to `parent`.
pub(crate) fn text(ui: &mut Ui<Devtools>, parent: NodeId, class: &str, text: &str) -> NodeId {
	let node = el(ui, parent, Tag::Span, class);
	ui.append_text(node, text);
	node
}

/// Sets or removes `hidden`.
pub(crate) fn set_hidden(ui: &mut Ui<Devtools>, node: NodeId, hidden: bool) {
	if hidden {
		ui.set_attr(node, "hidden", true);
	} else {
		ui.remove_attr(node, "hidden");
	}
}

/// Ms with precision for their size (`0.42`, `4.2`, `42`).
pub(crate) fn ms(v: f64) -> String {
	if v >= 100.0 {
		format!("{v:.0}")
	} else if v >= 10.0 {
		format!("{v:.1}")
	} else {
		format!("{v:.2}")
	}
}

/// A byte count (`512 B`, `12.3 KB`, `4.1 MB`).
pub(crate) fn bytes(n: u64) -> String {
	#[expect(clippy::cast_precision_loss, reason = "a display value")]
	let v = n as f64;
	if v >= 1024.0 * 1024.0 * 1024.0 {
		format!("{:.2} GB", v / (1024.0 * 1024.0 * 1024.0))
	} else if v >= 1024.0 * 1024.0 {
		format!("{:.1} MB", v / (1024.0 * 1024.0))
	} else if v >= 1024.0 {
		format!("{:.1} KB", v / 1024.0)
	} else {
		format!("{n} B")
	}
}
