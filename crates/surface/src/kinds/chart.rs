//! `chart` (`docs/src/elements/motion.md`): series data drawn natively,
//! the usage heatmap and app dashboards.
//!
//! DOM:
//! - `div.sf-chart[data-kind][data-size](role=figure)`, the fill color in
//!   `--chart-c` (the `token` prop as a span of it draws).
//! - heatmap: `div.hm > [div.mls > span.ml (month labels, placed by `--at` =
//!   column index), div.grid > [div.rls > span.rl (row labels), div.wk (one per
//!   column, `--x` = its index for the column-staggered fade-in) >
//!   span.c[data-l=n|0..4] (titled with its tip)]]`: flex rows and columns, no
//!   grid placement.
//! - bars/spark: `div.bars > [span.b (one per value: `--v` = where it sits in
//!   the domain, 0–1, titled, `data-tone` = its `tone`), span.mk (one per mark,
//!   a dashed line across at `--v`, titled, `data-tone`)]`. The domain
//!   ([`domain`]) runs from `min` (default 0) to `max` (default the largest
//!   value or mark).
//! - line/area: `[div.lg > span.lgi… > [i.dot, span.t]] (the legend, several
//!   series only), div.ln > [div.pc > [div.plot > [div.gl > i.g… (gridlines at
//!   `--g`), svg.sv > [defs > linearGradient.ag#ga<i> > stop.s0 + stop.s1,
//!   g.se… > [path.fa (the area), path.st (the line)]], span.end… (each series'
//!   last point at `--x`/`--v`), div.ov > [span.col… (a hover band per point,
//!   titled, from `--x0` to `--x1`, its point at `--px`) > [i.vl, i.pd…
//!   (`--v`)], span.mk… (over the bands)]]], div.xl > span.x[.s|.e]… (`--x`)],
//!   [div.sd > span.lv (the last value, at `--v`)]]`. Every series' parts carry
//!   its color in `--sc`. The domain is [`span`]'s.
//! - donut: `div.dn > [div.fig > [div.ring > [svg.dv[.rd] > [circle.tr,
//!   circle.sg… (titled, `--sc`)], div.ctr > span.tot], span.cap], div.leg >
//!   div.lr… (titled, `--sc`) > [i.dot, span.t, span.v]]`.
//! - `div.sum`: the summary line.
//!
//! A heatmap is rebuilt when its props change: it is small (a year is 371
//! cells) and changes rarely. Bars and sparks update in place, because live
//! series (a job's req/s) change every second: each bar keeps its element,
//! so only bars added since the last frame play the entrance, and the rest
//! ease to their new height. Lines, areas and donuts keep their drawn parts
//! too while the number of series (or segments) stays: their arrival plays
//! once. A line's coordinates are its box's px ([`fit`] rewrites them when
//! the box changes size), so strokes and dots stay round at any aspect.

use std::{f64::consts::TAU, fmt::Write as _};

use serde_json::Value;
use stencil_term::Node;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	props::Props,
	text::{self, Span},
	tokens,
	view::{Cx, FitWhen, Mounted, Pass},
};

/// Builds or rebuilds a chart.
pub fn render_chart<A: HasUi>(cx: &mut Cx<'_, A>, node: &Node, m: &mut Mounted, pass: Pass) {
	if !pass.props {
		return;
	}
	let p = Props(node.props());
	let ui = &mut *cx.ui;
	let el = m.el;
	let kind: &'static str = match p.str("kind") {
		Some("bars") => "bars",
		Some("spark") => "spark",
		Some("line") => "line",
		Some("area") => "area",
		Some("donut") => "donut",
		_ => "heatmap",
	};
	let size: &'static str = match p.str("size") {
		Some("sm") => "sm",
		Some("lg") => "lg",
		_ => "md",
	};
	ui.set_attr(el, "data-kind", kind);
	ui.set_attr(el, "data-size", p.str("size").unwrap_or("md").to_owned());
	ui.set_attr(el, "role", "figure");
	let color = match p.str("token") {
		None | Some("accent") => ACCENT.to_owned(),
		Some(token) => tokens::fill_color(token).unwrap_or_else(|| "var(--accent)".to_owned()),
	};
	ui.style(el).var("--chart-c", &color);
	// The summary is drawn afresh under whatever the chart keeps.
	for child in ui.children(el).to_vec() {
		if ui.has_class(child, "sum") {
			ui.remove(child);
		}
	}
	match kind {
		"heatmap" => {
			*m.state::<Drawn>() = Drawn::None;
			ui.clear_children(el);
			heatmap(ui, el, p);
		},
		"bars" | "spark" => {
			*m.state::<Drawn>() = Drawn::None;
			// Bars keep their box ([`bars`]).
			let kept = ui
				.children(el)
				.first()
				.copied()
				.filter(|&first| ui.has_class(first, "bars"));
			if kept.is_none() {
				ui.clear_children(el);
			}
			bars(ui, el, kept, p);
		},
		"line" | "area" => plot(ui, el, m, kind, p),
		_ => donut(ui, el, m, size, p),
	}
	m.fit = matches!(kind, "line" | "area").then_some(FitWhen {
		resize: true,
		box_size: true,
		..FitWhen::default()
	});
	let summary = p.text("summary");
	if summary.is_empty() {
		ui.remove_attr(el, "aria-label");
	} else {
		ui.set_attr(el, "aria-label", text::plain(&summary));
		let sum = ui.create(Tag::Div);
		ui.add_class(sum, "sum");
		text::render(ui, sum, &summary);
		ui.append(el, sum);
	}
}

/// Redraws a line or area chart's lines in its plot's px once layout has
/// sized it (and again whenever that size changes).
pub fn fit<A: HasUi>(cx: &mut Cx<'_, A>, m: &mut Mounted) {
	let Drawn::Plot(d) = m.state::<Drawn>() else {
		return;
	};
	let ui = &mut *cx.ui;
	if !ui.contains(d.svg) {
		return;
	}
	// Window px; the drawing's user units are the svg's own CSS px.
	let zoom = ui.current_zoom(d.svg).max(f32::EPSILON);
	let s = ui.box_size(d.svg);
	let size = [s.w / zoom, s.h / zoom];
	if size == d.size {
		return;
	}
	d.size = size;
	let [w, h] = size;
	ui.set_attr(d.svg, "viewBox", format!("0 0 {w:.2} {h:.2}"));
	let (w, h) = (f64::from(w), f64::from(h));
	let base = (1.0 - d.base) * h;
	for (part, pts) in d.parts.iter().zip(&d.pts) {
		let (line, area) = paths(pts, w, h, base);
		ui.set_attr(part.stroke, "d", line);
		if let Some(fill) = part.fill {
			ui.set_attr(fill, "d", area);
		}
	}
}

/// The accent a chart draws in by default (omp's own when its theme sets one).
const ACCENT: &str = "var(--omp-accent, var(--accent))";

/// The colors series take in order when they name no `token`: the chart's
/// own, then the categorical palette `.sf-chart` defines.
const PALETTE: &[&str] = &[
	"var(--chart-c)",
	"var(--chart-2)",
	"var(--chart-3)",
	"var(--chart-4)",
	"var(--chart-5)",
	"var(--chart-6)",
	"var(--chart-7)",
	"var(--chart-8)",
	"var(--chart-9)",
	"var(--chart-10)",
];

/// Where the gridlines sit, 0 at the baseline to 1 at the top.
const GRID: [f64; 4] = [0.0, 1.0 / 3.0, 2.0 / 3.0, 1.0];

/// At most this many x labels show; more are thinned evenly.
const TICKS: usize = 8;

/// A donut's ring radius in its 100-unit box.
const RING: f64 = 40.0;

/// The gap between two donut segments, in hundredths of the ring.
const GAP: f64 = 1.2;

/// What a line, area or donut keeps between frames (bars keep their box in
/// the DOM, a heatmap nothing).
#[derive(Default)]
enum Drawn {
	#[default]
	None,
	Plot(Plot),
	Donut(Donut),
}

/// What a line or area chart is built for: another shape rebuilds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shape {
	kind:   &'static str,
	series: usize,
	/// Several series (`values` arrays): a legend, no last-value label.
	multi:  bool,
	/// The last value is labelled beside the plot.
	label:  bool,
}

/// A drawn line or area chart.
struct Plot {
	shape: Shape,
	svg:   NodeId,
	/// Marks and hover bands, redrawn on every change.
	ov:    NodeId,
	/// X labels, redrawn on every change.
	xl:    NodeId,
	lv:    Option<NodeId>,
	parts: Vec<Part>,
	/// Each series' points: x and value, 0–1 (`None`: a gap).
	pts:   Vec<Vec<Option<(f64, f64)>>>,
	/// Where zero sits, 0–1: what areas fill down to.
	base:  f64,
	/// The svg's size its paths were drawn for (CSS px); zero until [`fit`].
	size:  [f32; 2],
}

/// One series' elements.
struct Part {
	chip:   Option<[NodeId; 2]>,
	group:  NodeId,
	grad:   Option<NodeId>,
	fill:   Option<NodeId>,
	stroke: NodeId,
	end:    NodeId,
}

/// A drawn donut.
struct Donut {
	svg:  NodeId,
	segs: Vec<NodeId>,
	/// Legend rows: the row, its label, its value.
	rows: Vec<[NodeId; 3]>,
	tot:  NodeId,
	cap:  NodeId,
}

/// One series of a line or area chart.
struct Line<'a> {
	label:  &'a str,
	color:  String,
	/// Each point's value (`None`: a gap in the line) and own tooltip.
	points: Vec<(Option<f64>, Option<&'a str>)>,
}

/// The intensity step of a 0–1 value: 0 for none, then four steps of the fill.
fn level(v: f64) -> u8 {
	match v {
		v if v <= 0.0 => 0,
		v if v <= 0.25 => 1,
		v if v <= 0.5 => 2,
		v if v <= 0.75 => 3,
		_ => 4,
	}
}

/// Appends a `span.<class>` with plain text.
fn label<A: 'static>(ui: &mut Ui<A>, parent: NodeId, class: &str, content: &str) -> NodeId {
	let s = ui.create(Tag::Span);
	ui.add_class(s, class);
	text::render(ui, s, &[Span::plain(content)]);
	ui.append(parent, s);
	s
}

/// Appends a `<tag class>` to `parent`.
fn child<A: 'static>(ui: &mut Ui<A>, parent: NodeId, tag: Tag, class: &str) -> NodeId {
	let c = ui.create(tag);
	ui.add_class(c, class);
	ui.append(parent, c);
	c
}

/// Draws the heatmap grid.
fn heatmap<A: 'static>(ui: &mut Ui<A>, el: NodeId, p: Props<'_>) {
	let cells = p.arr("cells");
	let tips = p.arr("tips");
	let rows = p.arr("rows");
	let ncols = cells
		.iter()
		.map(|r| r.as_array().map_or_default(Vec::len))
		.max()
		.unwrap_or(0);
	let hm = ui.create(Tag::Div);
	ui.add_class(hm, "hm");
	ui.append(el, hm);
	let mls = ui.create(Tag::Div);
	ui.add_class(mls, "mls");
	ui.append(hm, mls);
	for col in p.arr("cols") {
		let (Some(at), Some(text)) =
			(col.get("at").and_then(Value::as_u64), col.get("label").and_then(Value::as_str))
		else {
			continue;
		};
		let ml = label(ui, mls, "ml", text);
		ui.style(ml)
			.var("--at", u32::try_from(at).unwrap_or(u32::MAX));
	}
	let grid = ui.create(Tag::Div);
	ui.add_class(grid, "grid");
	ui.append(hm, grid);
	let rls = ui.create(Tag::Div);
	ui.add_class(rls, "rls");
	ui.append(grid, rls);
	for y in 0..cells.len() {
		label(ui, rls, "rl", rows.get(y).and_then(Value::as_str).unwrap_or(""));
	}
	for x in 0..ncols {
		let wk = ui.create(Tag::Div);
		ui.add_class(wk, "wk");
		ui.style(wk).var("--x", x);
		ui.append(grid, wk);
		for (y, row) in cells.iter().enumerate() {
			let c = ui.create(Tag::Span);
			ui.add_class(c, "c");
			let l = match row.get(x) {
				Some(v) => v
					.as_f64()
					.map_or_else(|| "n".to_owned(), |v| level(v).to_string()),
				None => "n".to_owned(),
			};
			ui.set_attr(c, "data-l", l);
			if let Some(tip) = tips.get(y).and_then(|t| t.get(x)).and_then(Value::as_str) {
				ui.set_attr(c, "title", tip.to_owned());
			}
			ui.append(wk, c);
		}
	}
}

/// The value range a bar series spans, `lo` at the bottom and `hi` at the
/// top: `min` and `max` when given (finite), else from 0 up to the largest
/// of `values` (the series and the marks). `None` when it is empty or
/// inverted (`hi` ≤ `lo`): nothing has a height then.
fn domain(
	min: Option<f64>,
	max: Option<f64>,
	values: impl IntoIterator<Item = f64>,
) -> Option<(f64, f64)> {
	let lo = min.filter(|v| v.is_finite()).unwrap_or(0.0);
	let hi = max.filter(|v| v.is_finite()).unwrap_or_else(|| {
		values
			.into_iter()
			.filter(|v| v.is_finite())
			.fold(f64::NEG_INFINITY, f64::max)
	});
	(hi > lo).then_some((lo, hi))
}

/// The value range a line or area chart spans: `min` and `max` when given
/// (finite); else from 0 (or below the smallest of `values` when one is
/// negative) up to just above the largest, both rounded out to a round
/// number ([`nice`]) so the line keeps some air above it. `None` when it is
/// empty or inverted: every point sits on the baseline then.
fn span(
	min: Option<f64>,
	max: Option<f64>,
	values: impl IntoIterator<Item = f64>,
) -> Option<(f64, f64)> {
	let (low, high) = values
		.into_iter()
		.filter(|v| v.is_finite())
		.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
	let lo = min
		.filter(|v| v.is_finite())
		.unwrap_or_else(|| if low < 0.0 { -nice(-low) } else { 0.0 });
	let hi = max
		.filter(|v| v.is_finite())
		.unwrap_or_else(|| if high > 0.0 { nice(high) } else { 0.0 });
	(hi > lo).then_some((lo, hi))
}

/// The round number at or above `v` × 1.05 (> 0): 1, 1.2, 1.5, 2, 2.5, 3,
/// 4, 5, 6 or 8 times a power of ten.
fn nice(v: f64) -> f64 {
	let v = v * 1.05;
	let e = 10f64.powf(v.log10().floor());
	let f = v / e;
	let step = [1.0, 1.2, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0]
		.into_iter()
		.find(|&s| f <= s + 1e-9)
		.unwrap_or(10.0);
	step * e
}

/// Where `v` sits in `domain`, 0 at the bottom to 1 at the top, clamped; 0
/// in no domain.
fn place(v: f64, domain: Option<(f64, f64)>) -> f64 {
	match domain {
		Some((lo, hi)) if v.is_finite() => ((v - lo) / (hi - lo)).clamp(0.0, 1.0),
		_ => 0.0,
	}
}

/// The value of series item or mark `item`: its `value`, or the item itself
/// when it is a plain number (a table's spark cell sends bare values).
fn value_of(item: &Value) -> Option<f64> {
	item
		.as_f64()
		.or_else(|| item.get("value").and_then(Value::as_f64))
}

/// Item `item`'s own tooltip, its `title`.
fn title_of(item: &Value) -> Option<&str> {
	item.get("title").and_then(Value::as_str)
}

/// The color series `i` (`item`) draws in: its `token`, else the palette's.
fn color_of(item: &Value, i: usize) -> String {
	match item.get("token").and_then(Value::as_str) {
		Some("accent") => ACCENT.to_owned(),
		token => token
			.and_then(tokens::fill_color)
			.unwrap_or_else(|| PALETTE[i % PALETTE.len()].to_owned()),
	}
}

/// `i` as a float (counts are small).
fn float(i: usize) -> f64 {
	f64::from(u32::try_from(i).unwrap_or(u32::MAX))
}

/// Where point `i` of `n` sits across the plot, 0–1 (a lone point in the
/// middle).
fn at(i: usize, n: usize) -> f64 {
	if n < 2 { 0.5 } else { float(i) / float(n - 1) }
}

/// `v` short enough for a label: three significant digits or so, thousands
/// as `k`, millions `M`, billions `B`, a true minus sign.
fn compact(v: f64) -> String {
	let a = v.abs();
	let (n, suffix) = match a {
		a if a >= 1e9 => (v / 1e9, "B"),
		a if a >= 1e6 => (v / 1e6, "M"),
		a if a >= 1e3 => (v / 1e3, "k"),
		_ => (v, ""),
	};
	let digits = if n.abs() >= 100.0 {
		0
	} else if n.abs() >= 10.0 || !suffix.is_empty() {
		1
	} else {
		2
	};
	let mut s = format!("{n:.digits$}");
	if s.contains('.') {
		let keep = s.trim_end_matches('0').trim_end_matches('.').len();
		s.truncate(keep);
	}
	if s == "-0" {
		"0".clone_into(&mut s);
	}
	format!("{}{suffix}", s.replacen('-', "−", 1))
}

/// `v` ([`compact`]) with `unit`: a currency symbol (`$`, `€`, `£`, `¥`)
/// leads it (`$51.4`, `−$3`), `%`, `×` and `°` attach after it, words follow
/// a space.
fn with_unit(v: f64, unit: Option<&str>) -> String {
	let n = compact(v);
	match unit {
		None | Some("") => n,
		Some(u @ ("$" | "€" | "£" | "¥")) => match n.strip_prefix('−') {
			Some(abs) => format!("−{u}{abs}"),
			None => format!("{u}{n}"),
		},
		Some(u) if u.starts_with(['%', '×', '°']) => format!("{n}{u}"),
		Some(u) => format!("{n} {u}"),
	}
}

/// The indices of `labels` that show: the non-empty ones, thinned evenly to
/// at most `cap`.
fn ticks(labels: &[&str], cap: usize) -> Vec<usize> {
	let shown = labels.iter().filter(|l| !l.is_empty()).count();
	let step = shown.div_ceil(cap.max(1)).max(1);
	labels
		.iter()
		.enumerate()
		.filter(|(_, l)| !l.is_empty())
		.enumerate()
		.filter(|(k, _)| k % step == 0)
		.map(|(_, (i, _))| i)
		.collect()
}

/// A series' line and area path data in a `w`×`h` box: `pts` (x and value,
/// 0–1) joined by straight segments, a gap (`None`) starting a new run; a
/// lone point is a dot. The area runs down to `base` (px from the top).
fn paths(pts: &[Option<(f64, f64)>], w: f64, h: f64, base: f64) -> (String, String) {
	let (mut line, mut area) = (String::new(), String::new());
	let xy = |&(x, v): &(f64, f64)| (x * w, (1.0 - v) * h);
	for run in pts.split(Option::is_none) {
		let mut points = run.iter().flatten().map(xy);
		let Some((x0, y0)) = points.next() else {
			continue;
		};
		let _ = write!(line, "M{x0:.1} {y0:.1}");
		if run.len() == 1 {
			line.push_str("h0.01");
			continue;
		}
		let _ = write!(area, "M{x0:.1} {base:.1}L{x0:.1} {y0:.1}");
		let mut xn = x0;
		for (x, y) in points {
			let _ = write!(line, "L{x:.1} {y:.1}");
			let _ = write!(area, "L{x:.1} {y:.1}");
			xn = x;
		}
		let _ = write!(area, "L{xn:.1} {base:.1}Z");
	}
	(line, area)
}

/// A line or area chart's series: one per `series` entry carrying a
/// `values` array (several), else one made of every entry. True for several.
fn lines(p: Props<'_>) -> (Vec<Line<'_>>, bool) {
	let items = p.arr("series");
	let multi = items
		.iter()
		.any(|s| s.get("values").is_some_and(Value::is_array));
	if !multi {
		let line = Line {
			label:  "",
			color:  PALETTE[0].to_owned(),
			points: items.iter().map(|v| (value_of(v), title_of(v))).collect(),
		};
		return (vec![line], false);
	}
	let lines = items
		.iter()
		.filter_map(|s| Some((s, s.get("values")?.as_array()?)))
		.enumerate()
		.map(|(i, (s, values))| Line {
			label:  s.get("label").and_then(Value::as_str).unwrap_or(""),
			color:  color_of(s, i),
			points: values.iter().map(|v| (value_of(v), title_of(v))).collect(),
		})
		.collect();
	(lines, true)
}

/// The x labels of a line chart: `labels`, else (one series) its entries'
/// `label`s.
fn x_labels(p: Props<'_>, multi: bool) -> Vec<&str> {
	let labels = p.arr("labels");
	let source = if labels.is_empty() && !multi {
		p.arr("series")
	} else {
		labels
	};
	source
		.iter()
		.map(|l| {
			l.as_str()
				.or_else(|| l.get("label").and_then(Value::as_str))
				.unwrap_or("")
		})
		.collect()
}

/// Draws a line or area chart into `el`, keeping the parts drawn last time
/// when the shape is the same.
fn plot<A: 'static>(ui: &mut Ui<A>, el: NodeId, m: &mut Mounted, kind: &'static str, p: Props<'_>) {
	let (series, multi) = lines(p);
	let n = series.iter().map(|s| s.points.len()).max().unwrap_or(0);
	let unit = p.str("unit");
	let last = series
		.first()
		.and_then(|s| s.points.iter().rev().find_map(|(v, _)| *v));
	// Several series never label their last value.
	let tag: Option<Vec<Span>> = match p.get("last") {
		Some(Value::Bool(false)) => None,
		Some(Value::String(_) | Value::Array(_)) => Some(p.text("last")),
		_ => last.map(|v| vec![Span::plain(&with_unit(v, unit))]),
	}
	.filter(|_| !multi);
	let shape = Shape { kind, series: series.len(), multi, label: tag.is_some() };
	let st = m.state::<Drawn>();
	if !matches!(st, Drawn::Plot(d) if d.shape == shape && ui.contains(d.svg)) {
		ui.clear_children(el);
		*st = Drawn::Plot(build_plot(ui, el, shape));
	}
	let Drawn::Plot(d) = st else {
		return;
	};
	let marks = p.arr("marks");
	let dom = span(
		p.num("min"),
		p.num("max"),
		series
			.iter()
			.flat_map(|s| s.points.iter().filter_map(|(v, _)| *v))
			.chain(marks.iter().filter_map(value_of)),
	);
	d.base = place(0.0, dom);
	d.size = [0.0, 0.0];
	d.pts.clear();
	for (s, part) in series.iter().zip(&d.parts) {
		for at_el in [Some(part.group), part.grad, Some(part.end)]
			.into_iter()
			.flatten()
			.chain(part.chip.map(|[c, _]| c))
		{
			ui.style(at_el).var("--sc", &s.color);
		}
		if let Some([_, t]) = part.chip {
			ui.set_text(t, s.label);
		}
		let pts: Vec<Option<(f64, f64)>> = s
			.points
			.iter()
			.enumerate()
			.map(|(i, (v, _))| v.map(|v| (at(i, n), place(v, dom))))
			.collect();
		match pts.iter().rev().find_map(|p| *p) {
			Some((x, v)) => {
				ui.style(part.end).var("--x", x).var("--v", v);
				ui.remove_class(part.end, "off");
			},
			None => ui.add_class(part.end, "off"),
		}
		d.pts.push(pts);
	}
	if let (Some(lv), Some(spans)) = (d.lv, &tag) {
		text::render(ui, lv, spans);
		let v = d
			.pts
			.first()
			.and_then(|pts| pts.iter().rev().find_map(|p| *p));
		ui.style(lv).var("--v", v.map_or(0.0, |(_, v)| v));
	}
	// Hover bands, then the marks over them (their own tooltips).
	ui.clear_children(d.ov);
	let xs = x_labels(p, multi);
	for j in 0..n {
		if series
			.iter()
			.all(|s| s.points.get(j).is_none_or(|(v, _)| v.is_none()))
		{
			continue;
		}
		let x = at(j, n);
		let x0 = if j == 0 {
			0.0
		} else {
			f64::midpoint(at(j - 1, n), x)
		};
		let x1 = if j + 1 >= n {
			1.0
		} else {
			f64::midpoint(x, at(j + 1, n))
		};
		let col = child(ui, d.ov, Tag::Span, "col");
		ui.style(col)
			.var("--x0", x0)
			.var("--x1", x1)
			.var("--px", if x1 > x0 { (x - x0) / (x1 - x0) } else { 0.5 });
		child(ui, col, Tag::I, "vl");
		let xl = xs.get(j).copied().unwrap_or("");
		let mut tip = String::new();
		if !multi && let Some(title) = series[0].points[j].1 {
			tip.push_str(title);
		} else {
			tip.push_str(xl);
		}
		for (s, pts) in series.iter().zip(&d.pts) {
			let Some((Some(v), _)) = s.points.get(j) else {
				continue;
			};
			let pd = child(ui, col, Tag::I, "pd");
			let at_v = pts[j].map_or(0.0, |(_, v)| v);
			ui.style(pd).var("--sc", &s.color).var("--v", at_v);
			if !multi && series[0].points[j].1.is_some() {
				continue;
			}
			if !tip.is_empty() {
				tip.push_str(" · ");
			}
			if !s.label.is_empty() {
				tip.push_str(s.label);
				tip.push(' ');
			}
			tip.push_str(&with_unit(*v, unit));
		}
		ui.set_attr(col, "title", tip);
	}
	marks_into(ui, d.ov, marks, dom);
	ui.clear_children(d.xl);
	let shown = ticks(&xs, TICKS);
	for &i in &shown {
		let x = at(i, n.max(xs.len()));
		let s = label(ui, d.xl, "x", xs[i]);
		ui.style(s).var("--x", x);
		if x <= 0.0 {
			ui.add_class(s, "s");
		} else if x >= 1.0 {
			ui.add_class(s, "e");
		}
	}
	ui.toggle_class(d.xl, "off", shown.is_empty());
	if let Some(lv) = d.lv {
		ui.toggle_class(lv, "nx", shown.is_empty());
	}
}

/// Builds the parts of a line or area chart of `shape` into `el`.
fn build_plot<A: 'static>(ui: &mut Ui<A>, el: NodeId, shape: Shape) -> Plot {
	let lg = shape.multi.then(|| child(ui, el, Tag::Div, "lg"));
	let ln = child(ui, el, Tag::Div, "ln");
	let pc = child(ui, ln, Tag::Div, "pc");
	let plot = child(ui, pc, Tag::Div, "plot");
	let gl = child(ui, plot, Tag::Div, "gl");
	ui.set_attr(gl, "aria-hidden", "true");
	for g in GRID {
		let i = child(ui, gl, Tag::I, "g");
		ui.style(i).var("--g", g);
	}
	let svg = child(ui, plot, Tag::Svg, "sv");
	ui.set_attr(svg, "aria-hidden", "true");
	ui.set_attr(svg, "preserveAspectRatio", "none");
	// A line's single series lies over a soft area; areas fill every series.
	let filled = shape.kind == "area" || !shape.multi;
	let defs = filled.then(|| child(ui, svg, Tag::Defs, "df"));
	let mut parts = Vec::with_capacity(shape.series);
	for i in 0..shape.series {
		let chip = lg.map(|lg| {
			let c = child(ui, lg, Tag::Span, "lgi");
			child(ui, c, Tag::I, "dot");
			[c, child(ui, c, Tag::Span, "t")]
		});
		let grad = defs.map(|defs| {
			let g = child(ui, defs, Tag::LinearGradient, "ag");
			ui.set_attr(g, "id", format!("ga{i}"));
			for (a, v) in [("x1", "0"), ("y1", "0"), ("x2", "0"), ("y2", "1")] {
				ui.set_attr(g, a, v);
			}
			for (class, offset) in [("s0", "0"), ("s1", "1")] {
				let s = child(ui, g, Tag::Stop, class);
				ui.set_attr(s, "offset", offset);
			}
			g
		});
		let group = child(ui, svg, Tag::G, "se");
		ui.style(group).var("--i", i);
		let fill = grad.map(|_| {
			let f = child(ui, group, Tag::Path, "fa");
			ui.set_attr(f, "fill", format!("url(#ga{i})"));
			f
		});
		let stroke = child(ui, group, Tag::Path, "st");
		ui.set_attr(stroke, "pathLength", "1");
		parts.push(Part { chip, group, grad, fill, stroke, end: svg });
	}
	for (i, part) in parts.iter_mut().enumerate() {
		part.end = child(ui, plot, Tag::Span, "end");
		ui.style(part.end).var("--i", i);
	}
	let ov = child(ui, plot, Tag::Div, "ov");
	let xl = child(ui, pc, Tag::Div, "xl");
	ui.set_attr(xl, "aria-hidden", "true");
	let lv = shape.label.then(|| {
		let sd = child(ui, ln, Tag::Div, "sd");
		child(ui, sd, Tag::Span, "lv")
	});
	Plot {
		shape,
		svg,
		ov,
		xl,
		lv,
		parts,
		pts: Vec::with_capacity(shape.series),
		base: 0.0,
		size: [0.0, 0.0],
	}
}

/// Each donut segment's dash and where it starts, in hundredths of the ring
/// (`None` for a value that draws nothing: zero, negative or not finite),
/// and whether the segments take round caps: only when every one is long
/// enough to keep its gaps with them. `width` is the ring's stroke width in
/// its 100-unit box.
fn arcs(values: &[f64], width: f64) -> (Vec<Option<(f64, f64)>>, bool) {
	let shown = |v: f64| v.is_finite() && v > 0.0;
	let total: f64 = values.iter().copied().filter(|&v| shown(v)).sum();
	let count = values.iter().filter(|&&v| shown(v)).count();
	if total <= 0.0 {
		return (vec![None; values.len()], false);
	}
	let gap = if count > 1 { GAP } else { 0.0 };
	// Both round caps together, in hundredths of the ring.
	let caps = width / (TAU * RING) * 100.0;
	let round = count > 1
		&& values
			.iter()
			.filter(|&&v| shown(v))
			.all(|&v| v / total * 100.0 - gap >= caps + 0.5);
	let trim = gap + if round { caps } else { 0.0 };
	let mut start = 0.0;
	let arcs = values
		.iter()
		.map(|&v| {
			if !shown(v) {
				return None;
			}
			let share = v / total * 100.0;
			let dash = (share - trim).max(share.min(0.3));
			let arc = (dash, start + (share - dash) / 2.0);
			start += share;
			Some(arc)
		})
		.collect();
	(arcs, round)
}

/// `share` (0–1) as a whole percentage, `<1%` for a sliver.
fn percent(share: f64) -> String {
	let p = share * 100.0;
	if p > 0.0 && p < 1.0 {
		"<1%".to_owned()
	} else {
		format!("{p:.0}%")
	}
}

/// Draws a donut into `el`, keeping the segments drawn last time when their
/// count is the same.
fn donut<A: 'static>(ui: &mut Ui<A>, el: NodeId, m: &mut Mounted, size: &str, p: Props<'_>) {
	let items = p.arr("series");
	let st = m.state::<Drawn>();
	if !matches!(st, Drawn::Donut(d) if d.segs.len() == items.len() && ui.contains(d.svg)) {
		ui.clear_children(el);
		*st = Drawn::Donut(build_donut(ui, el, items.len()));
	}
	let Drawn::Donut(d) = st else {
		return;
	};
	let width = match size {
		"sm" => 14.0,
		"lg" => 10.0,
		_ => 12.0,
	};
	let unit = p.str("unit");
	let values: Vec<f64> = items
		.iter()
		.map(|s| value_of(s).filter(|v| v.is_finite()).unwrap_or(0.0))
		.collect();
	let total: f64 = values.iter().filter(|v| **v > 0.0).sum();
	let (arcs, round) = arcs(&values, width);
	ui.toggle_class(d.svg, "rd", round);
	for (i, (item, &v)) in items.iter().zip(&values).enumerate() {
		let (seg, [row, t, val]) = (d.segs[i], d.rows[i]);
		let color = color_of(item, i);
		let name = item.get("label").and_then(Value::as_str).unwrap_or("");
		let tip = title_of(item).map_or_else(
			|| {
				let share = if total > 0.0 { v.max(0.0) / total } else { 0.0 };
				let figures = format!("{} · {}", with_unit(v, unit), percent(share));
				if name.is_empty() {
					figures
				} else {
					format!("{name} · {figures}")
				}
			},
			str::to_owned,
		);
		ui.style(seg).var("--sc", &color).var("--i", i);
		ui.style(row).var("--sc", &color).var("--i", i);
		ui.set_text(t, name);
		ui.set_text(val, &with_unit(v, unit));
		ui.set_attr(row, "title", tip.clone());
		ui.set_attr(seg, "title", tip);
		if let Some((dash, start)) = arcs[i] {
			ui.set_attr(seg, "stroke-dasharray", format!("{dash:.3} 100"));
			ui.set_attr(seg, "stroke-dashoffset", format!("{:.3}", -start));
			ui.set_attr(seg, "stroke-width", width);
			ui.remove_class(seg, "off");
		} else {
			ui.set_attr(seg, "stroke-dasharray", "0 100");
			ui.set_attr(seg, "stroke-width", "0");
			ui.add_class(seg, "off");
		}
	}
	let track = ui.children(d.svg).first().copied();
	if let Some(track) = track {
		ui.set_attr(track, "stroke-width", width);
	}
	let given = p.text("total");
	if text::plain(&given).is_empty() {
		text::render(ui, d.tot, &[Span::plain(&with_unit(total, unit))]);
	} else {
		text::render(ui, d.tot, &given);
	}
	let caption = p.text("caption");
	text::render(ui, d.cap, &caption);
	ui.toggle_class(d.cap, "off", text::plain(&caption).is_empty());
}

/// Builds a donut of `n` segments into `el`.
fn build_donut<A: 'static>(ui: &mut Ui<A>, el: NodeId, n: usize) -> Donut {
	let dn = child(ui, el, Tag::Div, "dn");
	let fig = child(ui, dn, Tag::Div, "fig");
	let ring = child(ui, fig, Tag::Div, "ring");
	let svg = child(ui, ring, Tag::Svg, "dv");
	ui.set_attr(svg, "viewBox", "0 0 100 100");
	ui.set_attr(svg, "aria-hidden", "true");
	let circle = |ui: &mut Ui<A>, class: &str| {
		let c = child(ui, svg, Tag::Circle, class);
		for (a, v) in [("cx", 50.0), ("cy", 50.0), ("r", RING)] {
			ui.set_attr(c, a, v);
		}
		c
	};
	circle(ui, "tr");
	let segs = (0..n)
		.map(|_| {
			let c = circle(ui, "sg");
			ui.set_attr(c, "pathLength", "100");
			ui.set_attr(c, "transform", "rotate(-90 50 50)");
			c
		})
		.collect();
	let ctr = child(ui, ring, Tag::Div, "ctr");
	let tot = child(ui, ctr, Tag::Span, "tot");
	// Under the ring: a caption rarely fits the hole beside the total.
	let cap = child(ui, fig, Tag::Span, "cap");
	let leg = child(ui, dn, Tag::Div, "leg");
	let rows = (0..n)
		.map(|_| {
			let row = child(ui, leg, Tag::Div, "lr");
			let dot = child(ui, row, Tag::I, "dot");
			ui.set_attr(dot, "aria-hidden", "true");
			[row, child(ui, row, Tag::Span, "t"), child(ui, row, Tag::Span, "v")]
		})
		.collect();
	Donut { svg, segs, rows, tot, cap }
}

/// Sets `el`'s `data-tone` to `item`'s `tone` when it names a known tone,
/// else clears it (a kept bar may have had one).
fn tone<A: 'static>(ui: &mut Ui<A>, el: NodeId, item: &Value) {
	match item
		.get("tone")
		.and_then(Value::as_str)
		.filter(|t| tokens::TONES.contains(t))
	{
		Some(tone) => ui.set_attr(el, "data-tone", tone.to_owned()),
		None => ui.remove_attr(el, "data-tone"),
	}
}

/// Appends a `span.mk` per mark (a dashed line across at its value in
/// `domain`, titled, in its tone) to `parent`.
fn marks_into<A: 'static>(
	ui: &mut Ui<A>,
	parent: NodeId,
	marks: &[Value],
	domain: Option<(f64, f64)>,
) {
	for m in marks {
		let Some(v) = value_of(m) else { continue };
		let mk = ui.create(Tag::Span);
		ui.add_class(mk, "mk");
		ui.style(mk).var("--v", place(v, domain));
		tone(ui, mk, m);
		if let Some(title) = m.get("title").and_then(Value::as_str) {
			ui.set_attr(mk, "title", title.to_owned());
		}
		ui.append(parent, mk);
	}
}

/// Draws a bar series (`bars`) or a sparkline of thin bars (`spark`), and
/// the marks across it, into `kept` (the box drawn last time) when given.
/// Bars are matched by position: the first draw staggers every bar's
/// entrance by its index, a later one lets only the added bars enter, at
/// once.
fn bars<A: 'static>(ui: &mut Ui<A>, el: NodeId, kept: Option<NodeId>, p: Props<'_>) {
	let box_ = kept.unwrap_or_else(|| {
		let box_ = ui.create(Tag::Div);
		ui.add_class(box_, "bars");
		ui.append(el, box_);
		box_
	});
	series(ui, box_, p.arr("series"), p.arr("marks"), (p.num("min"), p.num("max")));
}

/// Fills `div.bars` `box_` with a bar per `series` item (`{value, tone,
/// title|label}` or a bare number) and a line per mark, over the domain
/// `min`..`max` ([`domain`]): the chart kind's bars and sparks, and a
/// table's spark cells. Bars are matched by position (see [`bars`]).
pub(crate) fn series<A: 'static>(
	ui: &mut Ui<A>,
	box_: NodeId,
	series: &[Value],
	marks: &[Value],
	(min, max): (Option<f64>, Option<f64>),
) {
	let domain = domain(min, max, series.iter().chain(marks).filter_map(value_of));
	let mut drawn = Vec::new();
	for child in ui.children(box_).to_vec() {
		if ui.has_class(child, "b") {
			drawn.push(child);
		} else {
			ui.remove(child);
		}
	}
	let first_draw = drawn.is_empty();
	for (i, s) in series.iter().enumerate() {
		let v = value_of(s).unwrap_or(0.0);
		let b = drawn.get(i).copied().unwrap_or_else(|| {
			let b = ui.create(Tag::Span);
			ui.add_class(b, "b");
			ui.style(b).var("--x", if first_draw { i } else { 0 });
			ui.append(box_, b);
			b
		});
		ui.style(b).var("--v", place(v, domain));
		tone(ui, b, s);
		let title = s
			.get("title")
			.and_then(Value::as_str)
			.or_else(|| s.get("label").and_then(Value::as_str));
		match title {
			Some(title) => ui.set_attr(b, "title", title.to_owned()),
			None => ui.remove_attr(b, "title"),
		}
	}
	for &extra in drawn.iter().skip(series.len()) {
		ui.remove(extra);
	}
	marks_into(ui, box_, marks, domain);
}

#[cfg(test)]
mod tests {
	use super::{GAP, arcs, compact, domain, level, nice, paths, place, span, ticks, with_unit};

	#[test]
	fn the_domain_runs_from_zero_to_the_largest_value_or_mark() {
		assert_eq!(domain(None, None, [3.0, 8.0, 5.0]), Some((0.0, 8.0)));
		// A target above every value still fits under the top.
		assert_eq!(domain(None, None, [3.0, 8.0, 12.0]), Some((0.0, 12.0)));
		assert_eq!(place(6.0, Some((0.0, 12.0))), 0.5);
	}

	#[test]
	fn min_and_max_fix_the_domain_and_clamp_what_falls_outside() {
		let d = domain(Some(40.0), Some(50.0), [10.0, 99.0]);
		assert_eq!(d, Some((40.0, 50.0)));
		assert_eq!([39.0, 45.0, 51.0].map(|v| place(v, d)), [0.0, 0.5, 1.0]);
		// Only `min`: the top is still the largest value.
		assert_eq!(domain(Some(2.0), None, [4.0, 6.0]), Some((2.0, 6.0)));
	}

	#[test]
	fn degenerate_domains_draw_nothing_tall() {
		// Flat at zero, all negative, inverted bounds, no values at all.
		assert_eq!(domain(None, None, [0.0, 0.0]), None);
		assert_eq!(domain(None, None, [-3.0, -1.0]), None);
		assert_eq!(domain(Some(5.0), Some(5.0), [5.0]), None);
		assert_eq!(domain(Some(9.0), Some(1.0), [5.0]), None);
		assert_eq!(domain(None, None, []), None);
		assert_eq!(place(5.0, None), 0.0);
		// Non-finite bounds and values are ignored.
		let unbounded = domain(Some(f64::NAN), Some(f64::INFINITY), [f64::NAN, 2.0]);
		assert_eq!(unbounded, Some((0.0, 2.0)));
		assert_eq!(place(f64::NAN, Some((0.0, 2.0))), 0.0);
	}

	#[test]
	fn heatmap_levels_split_into_four_steps_above_zero() {
		// Senders quantize to quarters (level / 4): each quarter is its own step.
		assert_eq!([0.0, 0.25, 0.5, 0.75, 1.0].map(level), [0, 1, 2, 3, 4]);
		assert_eq!([0.1, 0.3, 0.6, 0.9].map(level), [1, 2, 3, 4]);
	}

	fn close(a: f64, b: f64) -> bool {
		(a - b).abs() < 1e-9
	}

	#[test]
	fn a_line_domain_rounds_out_and_keeps_air_above_the_top() {
		// 182 → 200: the last point sits under the top, not on it.
		let d = span(None, None, [120.0, 182.0]).expect("a domain");
		assert!(close(d.0, 0.0) && close(d.1, 200.0), "{d:?}");
		// A value already round still gets air: 100 → 120.
		let d = span(None, None, [100.0]).expect("a domain");
		assert!(close(d.1, 120.0), "{d:?}");
		assert!(close(nice(0.9), 1.0) && close(nice(7.0), 8.0) && close(nice(9.6), 12.0));
		// Negative values pull the bottom below zero.
		let d = span(None, None, [-4.0, 10.0]).expect("a domain");
		assert!(close(d.0, -5.0) && close(d.1, 12.0), "{d:?}");
	}

	#[test]
	fn a_line_domain_takes_min_and_max_as_given_and_clamps() {
		let d = span(Some(100.0), Some(200.0), [50.0, 150.0, 250.0]);
		assert_eq!(d, Some((100.0, 200.0)));
		assert_eq!([50.0, 150.0, 250.0].map(|v| place(v, d)), [0.0, 0.5, 1.0]);
		// Only `min`: the top still rounds out above the values.
		let d = span(Some(150.0), None, [180.0]).expect("a domain");
		assert!(close(d.0, 150.0) && close(d.1, 200.0), "{d:?}");
		// Flat at zero, no values, inverted: every point on the baseline.
		assert_eq!(span(None, None, [0.0, 0.0]), None);
		assert_eq!(span(None, None, []), None);
		assert_eq!(span(Some(9.0), Some(1.0), [5.0]), None);
		assert_eq!(span(None, None, [f64::NAN, f64::INFINITY]), None);
	}

	#[test]
	fn lines_break_at_gaps_and_areas_close_on_the_baseline() {
		let pts = [Some((0.0, 0.0)), Some((0.5, 1.0)), None, Some((1.0, 0.5))];
		let (line, area) = paths(&pts, 100.0, 50.0, 50.0);
		assert_eq!(line, "M0.0 50.0L50.0 0.0M100.0 25.0h0.01");
		// The lone point after the gap is a dot: no area under it.
		assert_eq!(area, "M0.0 50.0L0.0 50.0L50.0 0.0L50.0 50.0Z");
		assert_eq!(paths(&[None, None], 10.0, 10.0, 10.0), (String::new(), String::new()));
	}

	#[test]
	fn x_labels_thin_evenly_and_skip_empty_ones() {
		assert_eq!(ticks(&["Mon", "", "Wed", "", "Fri"], 8), [0, 2, 4]);
		let many = ["a"; 30];
		assert_eq!(ticks(&many, 8), [0, 4, 8, 12, 16, 20, 24, 28]);
		assert!(ticks(&[], 8).is_empty());
	}

	#[test]
	fn values_print_short_with_their_unit() {
		assert_eq!(compact(1200.0), "1.2k");
		assert_eq!(compact(552.0), "552");
		assert_eq!(compact(12.34), "12.3");
		assert_eq!(compact(4.12345), "4.12");
		assert_eq!(compact(2_500_000.0), "2.5M");
		assert_eq!(compact(-0.001), "0");
		assert_eq!(compact(-42.0), "−42");
		assert_eq!(with_unit(182.0, Some("ms")), "182 ms");
		assert_eq!(with_unit(64.0, Some("%")), "64%");
	}

	#[test]
	fn donut_segments_share_the_ring_with_gaps() {
		let (a, round) = arcs(&[50.0, 0.0, 50.0, -3.0, f64::NAN], 12.0);
		assert!(round, "two halves are long enough for round caps");
		assert_eq!([a[1], a[3], a[4]], [None, None, None]);
		let (Some((d0, s0)), Some((d2, s2))) = (a[0], a[2]) else {
			panic!("{a:?}")
		};
		// Each half keeps its gap and caps inside its 50 hundredths.
		assert!(close(d0, d2) && d0 < 50.0 - GAP, "{d0}");
		assert!(close(s0, (50.0 - d0) / 2.0) && close(s2, 50.0 + s0), "{s0} {s2}");
		// One segment is the whole ring; a sliver keeps the caps square.
		let (a, round) = arcs(&[7.0], 12.0);
		assert_eq!((a, round), (vec![Some((100.0, 0.0))], false));
		let (_, round) = arcs(&[99.0, 1.0], 12.0);
		assert!(!round);
		assert_eq!(arcs(&[0.0, 0.0], 12.0), (vec![None, None], false));
	}
}
