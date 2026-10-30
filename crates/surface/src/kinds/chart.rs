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
//! - `div.sum`: the summary line.
//!
//! A heatmap is rebuilt when its props change: it is small (a year is 371
//! cells) and changes rarely. Bars and sparks update in place, because live
//! series (a job's req/s) change every second: each bar keeps its element,
//! so only bars added since the last frame play the entrance, and the rest
//! ease to their new height.

use serde_json::Value;
use stencil_term::Node;
use stencil_ui::{HasUi, NodeId, Tag, Ui};

use crate::{
	props::Props,
	text::{self, Span},
	tokens,
	view::{Cx, Mounted, Pass},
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
		_ => "heatmap",
	};
	ui.set_attr(el, "data-kind", kind);
	ui.set_attr(el, "data-size", p.str("size").unwrap_or("md").to_owned());
	ui.set_attr(el, "role", "figure");
	let color = match p.str("token") {
		None | Some("accent") => "var(--omp-accent, var(--accent))".to_owned(),
		Some(token) => tokens::fill_color(token).unwrap_or_else(|| "var(--accent)".to_owned()),
	};
	ui.style(el).var("--chart-c", &color);
	// Bars keep their box ([`bars`]); everything else is drawn afresh.
	let kept = (kind != "heatmap")
		.then(|| ui.children(el).first().copied())
		.flatten()
		.filter(|&first| ui.has_class(first, "bars"));
	match kept {
		None => ui.clear_children(el),
		Some(_) => {
			for child in ui.children(el).to_vec() {
				if ui.has_class(child, "sum") {
					ui.remove(child);
				}
			}
		},
	}
	if kind == "heatmap" {
		heatmap(ui, el, p);
	} else {
		bars(ui, el, kept, p);
	}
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
	for m in marks {
		let Some(v) = value_of(m) else { continue };
		let mk = ui.create(Tag::Span);
		ui.add_class(mk, "mk");
		ui.style(mk).var("--v", place(v, domain));
		tone(ui, mk, m);
		if let Some(title) = m.get("title").and_then(Value::as_str) {
			ui.set_attr(mk, "title", title.to_owned());
		}
		ui.append(box_, mk);
	}
}

#[cfg(test)]
mod tests {
	use super::{domain, level, place};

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
}
